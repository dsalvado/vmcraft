//! Automatic logon for Windows guests (UI.8). Windows' own mechanism: Winlogon's
//! `AutoAdminLogon` and `DefaultUserName` values, with the password as the LSA secret
//! `DefaultPassword` (the documented place for it; never the registry's plain-text
//! `DefaultPassword` value, which is removed). It is set inside the running guest
//! through the guest agent: a PowerShell script written to the guest's temporary folder
//! (holding no secret) reads the account and password from its standard input, so the
//! password is never on a command line, and deletes itself. The password is kept on
//! this computer only in the OS keyring, to set it again after a revert.

use std::time::{Duration, Instant};

use base64::Engine as _;
use qmp::ga::{GaError, GuestAgent, Timed};
use serde_json::{Value, json};
use zeroize::Zeroizing;

/// How long the script may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The script's exit code when the account doesn't exist in the guest.
const NO_ACCOUNT: i64 = 4;

/// The most of the guest's error output kept.
const MAX_OUTPUT: usize = 300;

/// The keyring entry holding VM `id`'s autologin password.
pub fn secret_name(id: &uuid::Uuid) -> String {
    format!("autologin-password-{id}")
}

/// Where the script goes in the guest.
pub fn script_path() -> String {
    format!(
        r"C:\Windows\Temp\{}-autologin.ps1",
        vm_core::branding::DIR_NAME
    )
}

/// The script: reads `on`, the account and the password (or `off`) from its standard
/// input. Exit codes: 0 done, 3 failed (the reason on its error output), 4 no such
/// account.
pub const SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
trap {
    Remove-Item -LiteralPath $PSCommandPath -ErrorAction SilentlyContinue
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 3
}
$lines = [Console]::In.ReadToEnd() -split "`n"
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class AutologonSecret {
    [StructLayout(LayoutKind.Sequential)]
    struct Text { public ushort Length; public ushort MaximumLength; public IntPtr Buffer; }
    [StructLayout(LayoutKind.Sequential)]
    struct Attributes { public int Length; public IntPtr Root; public IntPtr Name; public uint Flags; public IntPtr Descriptor; public IntPtr Quality; }
    [DllImport("advapi32.dll")] static extern uint LsaOpenPolicy(IntPtr system, ref Attributes attributes, uint access, out IntPtr policy);
    [DllImport("advapi32.dll")] static extern uint LsaStorePrivateData(IntPtr policy, ref Text name, IntPtr data);
    [DllImport("advapi32.dll")] static extern uint LsaClose(IntPtr policy);
    [DllImport("advapi32.dll")] static extern int LsaNtStatusToWinError(uint status);
    static Text Of(string s) {
        Text t = new Text();
        t.Buffer = Marshal.StringToHGlobalUni(s);
        t.Length = (ushort)(s.Length * 2);
        t.MaximumLength = (ushort)(s.Length * 2 + 2);
        return t;
    }
    public static void Store(string value) {
        Attributes attributes = new Attributes();
        attributes.Length = Marshal.SizeOf(attributes);
        IntPtr policy;
        uint status = LsaOpenPolicy(IntPtr.Zero, ref attributes, 0x000F0FFF, out policy);
        if (status != 0) { throw new Win32Exception(LsaNtStatusToWinError(status)); }
        Text name = Of("DefaultPassword");
        Text secret = new Text();
        IntPtr data = IntPtr.Zero;
        try {
            if (value != null) {
                secret = Of(value);
                data = Marshal.AllocHGlobal(Marshal.SizeOf(secret));
                Marshal.StructureToPtr(secret, data, false);
            }
            status = LsaStorePrivateData(policy, ref name, data);
            if (status != 0) { throw new Win32Exception(LsaNtStatusToWinError(status)); }
        } finally {
            Marshal.FreeHGlobal(name.Buffer);
            if (data != IntPtr.Zero) {
                Marshal.ZeroFreeGlobalAllocUnicode(secret.Buffer);
                Marshal.FreeHGlobal(data);
            }
            LsaClose(policy);
        }
    }
}
'@
$winlogon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
if ($lines[0] -eq 'on') {
    $account = $lines[1]
    if (Get-Command Get-LocalUser -ErrorAction SilentlyContinue) {
        if (-not (Get-LocalUser -Name $account -ErrorAction SilentlyContinue)) {
            Remove-Item -LiteralPath $PSCommandPath -ErrorAction SilentlyContinue
            exit 4
        }
    }
    [AutologonSecret]::Store($lines[2])
    Set-ItemProperty -Path $winlogon -Name DefaultUserName -Value $account
    Set-ItemProperty -Path $winlogon -Name DefaultDomainName -Value $env:COMPUTERNAME
    Set-ItemProperty -Path $winlogon -Name AutoAdminLogon -Value '1'
    Remove-ItemProperty -Path $winlogon -Name AutoLogonCount -ErrorAction SilentlyContinue
} else {
    Set-ItemProperty -Path $winlogon -Name AutoAdminLogon -Value '0'
    [AutologonSecret]::Store($null)
}
Remove-ItemProperty -Path $winlogon -Name DefaultPassword -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $PSCommandPath -ErrorAction SilentlyContinue
exit 0
"#;

/// What the script reads: on, with `account` and `password`, or off.
pub fn input(on: Option<(&str, &str)>) -> Zeroizing<String> {
    Zeroizing::new(match on {
        Some((account, password)) => format!("on\n{account}\n{password}"),
        None => "off".to_owned(),
    })
}

/// Sets automatic logon in the guest behind `agent` as `input` says, waiting for it.
pub fn apply<S: Timed>(agent: &mut GuestAgent<S>, input: &str) -> Result<(), String> {
    let path = script_path();
    write_script(agent, &path).map_err(|e| refused(&e))?;
    let stdin = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(input));
    let started = agent
        .execute(
            "guest-exec",
            &json!({
                "path": "powershell.exe",
                "arg": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", path],
                "input-data": stdin.as_str(),
                "capture-output": true,
            }),
        )
        .map_err(|e| refused(&e))?;
    let pid = started
        .get("pid")
        .and_then(Value::as_i64)
        .ok_or("The guest agent answered guest-exec with something unexpected.")?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let status = agent
            .execute("guest-exec-status", &json!({"pid": pid}))
            .map_err(|e| refused(&e))?;
        if status.get("exited").and_then(Value::as_bool) == Some(true) {
            return outcome(
                status.get("exitcode").and_then(Value::as_i64),
                &errors(&status),
            );
        }
        if Instant::now() > deadline {
            return Err(format!(
                "Setting up automatic logon was still going after {} s.",
                TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// What the script's exit `code` means, with its error output `errors`.
pub fn outcome(code: Option<i64>, errors: &str) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(NO_ACCOUNT) => Err("Windows has no account by that name.".into()),
        Some(code) if errors.is_empty() => Err(format!(
            "Windows couldn't set up automatic logon (code {code})."
        )),
        Some(_) => Err(format!("Windows couldn't set up automatic logon: {errors}")),
        None => Err("The autologin script was stopped.".into()),
    }
}

fn write_script<S: Timed>(agent: &mut GuestAgent<S>, path: &str) -> Result<(), GaError> {
    let reply = agent.execute("guest-file-open", &json!({"path": path, "mode": "w"}))?;
    let handle = reply.as_i64().ok_or_else(|| {
        GaError::Protocol(
            "the guest agent answered guest-file-open with something unexpected".into(),
        )
    })?;
    let written = agent.execute(
        "guest-file-write",
        &json!({"handle": handle,
                "buf-b64": base64::engine::general_purpose::STANDARD.encode(SCRIPT)}),
    );
    agent.execute("guest-file-close", &json!({"handle": handle}))?;
    written.map(|_| ())
}

fn refused(error: &GaError) -> String {
    match error {
        GaError::Command { desc, .. } => {
            format!("The guest agent won't set up automatic logon ({desc}).")
        }
        other => format!("The guest agent didn't answer: {other}."),
    }
}

/// The script's error output, decoded: printable characters only, the first
/// [`MAX_OUTPUT`] kept.
fn errors(status: &Value) -> String {
    status
        .get("err-data")
        .and_then(Value::as_str)
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .chars()
                .take(MAX_OUTPUT)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn the_script_holds_no_secret_and_names_no_product() {
        assert!(!SCRIPT.contains(vm_core::branding::DISPLAY_NAME));
        assert!(SCRIPT.contains("[Console]::In.ReadToEnd()"));
        assert!(script_path().ends_with("-autologin.ps1"));
    }

    #[test]
    fn input_and_outcomes() {
        assert_eq!(input(Some(("dsal", "pw"))).as_str(), "on\ndsal\npw");
        assert_eq!(input(None).as_str(), "off");
        assert!(outcome(Some(0), "").is_ok());
        assert!(outcome(Some(4), "").unwrap_err().contains("no account"));
        assert!(
            outcome(Some(3), "Access denied")
                .unwrap_err()
                .contains("Access denied")
        );
        assert!(outcome(None, "").is_err());
    }

    /// The script is written, then run with the account and password on its standard
    /// input only: never in its arguments or in the file.
    #[test]
    fn the_password_goes_only_on_standard_input() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let seen: Rc<RefCell<Vec<(String, Value)>>> = Rc::default();
        let log = Rc::clone(&seen);
        let mut agent = crate::test_agent::agent(move |name, args| {
            log.borrow_mut().push((name.to_owned(), args.clone()));
            match name {
                "guest-file-open" => json!({"return": 5}),
                "guest-file-write" => json!({"return": {"count": 1, "eof": false}}),
                "guest-file-close" => json!({"return": {}}),
                "guest-exec" => json!({"return": {"pid": 9}}),
                "guest-exec-status" => json!({"return": {"exited": true, "exitcode": 0}}),
                _ => json!({"error": {"class": "GenericError", "desc": "no"}}),
            }
        });
        apply(&mut agent, &input(Some(("tester", "s3cret-Pass")))).unwrap();
        let seen = seen.borrow();
        let exec = &seen.iter().find(|(n, _)| n == "guest-exec").unwrap().1;
        let stdin = base64::engine::general_purpose::STANDARD
            .decode(exec["input-data"].as_str().unwrap())
            .unwrap();
        assert_eq!(stdin, b"on\ntester\ns3cret-Pass");
        for (name, args) in seen.iter() {
            let text = args.to_string();
            assert!(!text.contains("s3cret"), "{name}: {text}");
            if name == "guest-file-write" {
                let file = base64::engine::general_purpose::STANDARD
                    .decode(args["buf-b64"].as_str().unwrap())
                    .unwrap();
                assert_eq!(file, SCRIPT.as_bytes());
            }
        }
        assert_eq!(exec["arg"][5], json!(script_path()));
    }

    #[test]
    fn a_missing_account_is_said() {
        let mut agent = crate::test_agent::agent(|name, _| match name {
            "guest-file-open" => json!({"return": 5}),
            "guest-exec" => json!({"return": {"pid": 9}}),
            "guest-exec-status" => json!({"return": {"exited": true, "exitcode": 4}}),
            _ => json!({"return": {}}),
        });
        let why = apply(&mut agent, &input(Some(("nobody", "x")))).unwrap_err();
        assert!(why.contains("no account"), "{why}");
    }

    #[test]
    fn secret_names_are_valid() {
        assert!(secrets::valid_name(&secret_name(&uuid::Uuid::new_v4())));
    }
}
