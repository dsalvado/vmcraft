#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

const NS: &str = "urn:schemas-microsoft-com:unattend";
const WCM: &str = "http://schemas.microsoft.com/WMIConfig/2002/State";

fn answers() -> Answers {
    Answers {
        arch: Arch::Amd64,
        firmware: Firmware::Uefi,
        edition: "Windows 11 Pro".into(),
        product_key: None,
        evaluation: false,
        ui_language: "en-US".into(),
        locale: "de-DE".into(),
        time_zone: "W. Europe Standard Time".into(),
        computer_name: computer_name_for("Win 11 Lab"),
        user: "dsal".into(),
        password: Zeroizing::new("Pa55-word.x".into()),
        drivers: Some(Drivers {
            versions: vec!["w11".into()],
            folders: vec![
                "vioscsi".into(),
                "NetKVM".into(),
                "Balloon".into(),
                "vioserial".into(),
            ],
            letters: vec!['D', 'E', 'F'],
        }),
        first_logon: "firstlogon.ps1".into(),
        install: true,
        create_account: true,
    }
}

/// The text of `parent`'s child `name`.
fn child<'a>(parent: roxmltree::Node<'a, 'a>, name: &str) -> roxmltree::Node<'a, 'a> {
    parent
        .children()
        .find(|n| n.has_tag_name((NS, name)))
        .unwrap_or_else(|| panic!("no {name} in {:?}", parent.tag_name()))
}

fn text<'a>(parent: roxmltree::Node<'a, 'a>, path: &[&str]) -> &'a str {
    let mut node = parent;
    for name in path {
        node = child(node, name);
    }
    node.text().unwrap_or_default()
}

/// The out-of-box pass's Shell-Setup component.
fn oobe_of<'a>(doc: &'a roxmltree::Document<'a>) -> roxmltree::Node<'a, 'a> {
    find(doc, "oobeSystem", "Microsoft-Windows-Shell-Setup")
}

/// The component `name` in pass `pass`.
fn find<'a>(doc: &'a roxmltree::Document<'a>, pass: &str, name: &str) -> roxmltree::Node<'a, 'a> {
    doc.root_element()
        .children()
        .filter(|n| n.attribute("pass") == Some(pass))
        .flat_map(|s| s.children())
        .find(|c| c.attribute("name") == Some(name))
        .unwrap_or_else(|| panic!("no {name} in {pass}"))
}

#[test]
fn the_answer_file_has_setups_structure() {
    let xml = autounattend(&answers()).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let root = doc.root_element();
    assert!(root.has_tag_name((NS, "unattend")));
    // The passes, in the order Setup runs them; nothing else at the top.
    let passes: Vec<&str> = root
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|s| {
            assert!(s.has_tag_name((NS, "settings")));
            s.attribute("pass").unwrap()
        })
        .collect();
    assert_eq!(passes, ["windowsPE", "specialize", "oobeSystem"]);
    // Every component as Setup wants it.
    let known = [
        "Microsoft-Windows-International-Core-WinPE",
        "Microsoft-Windows-PnpCustomizationsWinPE",
        "Microsoft-Windows-Setup",
        "Microsoft-Windows-Shell-Setup",
        "Microsoft-Windows-International-Core",
    ];
    for component in root
        .descendants()
        .filter(|n| n.has_tag_name((NS, "component")))
    {
        assert!(known.contains(&component.attribute("name").unwrap()));
        assert_eq!(component.attribute("processorArchitecture"), Some("amd64"));
        assert_eq!(
            component.attribute("publicKeyToken"),
            Some("31bf3856ad364e35")
        );
        assert_eq!(component.attribute("language"), Some("neutral"));
        assert_eq!(component.attribute("versionScope"), Some("nonSxS"));
    }
    // List items carry wcm:action="add".
    for item in [
        "PathAndCredentials",
        "CreatePartition",
        "ModifyPartition",
        "MetaData",
        "LocalAccount",
        "SynchronousCommand",
        "Disk",
    ] {
        for node in root.descendants().filter(|n| n.has_tag_name((NS, item))) {
            assert_eq!(node.attribute((WCM, "action")), Some("add"), "{item}");
        }
    }

    // windowsPE.
    let pe = find(
        &doc,
        "windowsPE",
        "Microsoft-Windows-International-Core-WinPE",
    );
    assert_eq!(text(pe, &["SetupUILanguage", "UILanguage"]), "en-US");
    assert_eq!(text(pe, &["UserLocale"]), "de-DE");
    let drivers = find(
        &doc,
        "windowsPE",
        "Microsoft-Windows-PnpCustomizationsWinPE",
    );
    let paths: Vec<&str> = drivers
        .descendants()
        .filter(|n| n.has_tag_name((NS, "Path")))
        .map(|n| n.text().unwrap())
        .collect();
    assert_eq!(paths.len(), 12);
    assert!(paths.contains(&"E:\\vioscsi\\w11\\amd64"));
    let keys: Vec<&str> = drivers
        .descendants()
        .filter_map(|n| n.attribute((WCM, "keyValue")))
        .collect();
    assert_eq!(keys.len(), 12, "each path its own key");
    let setup = find(&doc, "windowsPE", "Microsoft-Windows-Setup");
    let disk = child(child(setup, "DiskConfiguration"), "Disk");
    assert_eq!(text(disk, &["WillWipeDisk"]), "true");
    let kinds: Vec<&str> = child(disk, "CreatePartitions")
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|p| text(p, &["Type"]))
        .collect();
    assert_eq!(kinds, ["EFI", "MSR", "Primary"]);
    let image = child(child(setup, "ImageInstall"), "OSImage");
    assert_eq!(
        text(image, &["InstallFrom", "MetaData", "Value"]),
        "Windows 11 Pro"
    );
    assert_eq!(text(image, &["InstallTo", "PartitionID"]), "3");
    let user_data = child(setup, "UserData");
    assert_eq!(text(user_data, &["AcceptEula"]), "true");
    assert_eq!(
        text(user_data, &["ProductKey", "Key"]),
        generic_setup_code("Windows 11 Pro").unwrap()
    );

    // specialize.
    let special = find(&doc, "specialize", "Microsoft-Windows-Shell-Setup");
    assert_eq!(text(special, &["ComputerName"]), "WIN-11-LAB");
    assert_eq!(text(special, &["TimeZone"]), "W. Europe Standard Time");

    // oobeSystem.
    let oobe = find(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
    assert_eq!(text(oobe, &["OOBE", "HideOnlineAccountScreens"]), "true");
    let account = child(
        child(child(oobe, "UserAccounts"), "LocalAccounts"),
        "LocalAccount",
    );
    assert_eq!(text(account, &["Name"]), "dsal");
    assert_eq!(text(account, &["Password", "Value"]), "Pa55-word.x");
    // Windows Server asks for the built-in Administrator's password unless given it.
    assert_eq!(
        text(oobe, &["UserAccounts", "AdministratorPassword", "Value"]),
        "Pa55-word.x"
    );
    assert_eq!(text(oobe, &["AutoLogon", "LogonCount"]), "1");
    let command = text(
        oobe,
        &["FirstLogonCommands", "SynchronousCommand", "CommandLine"],
    );
    // Windows runs it from RunOnce, which skips command lines of 260 characters or more.
    assert!(command.len() <= MAX_LOGON_COMMAND, "{} long", command.len());
    assert!(command.starts_with("powershell.exe "), "{command}");
    assert!(command.contains("+'firstlogon.ps1';"), "{command}");
    // The longest name that still fits is refused past that.
    assert!(first_logon_command(&"x".repeat(200)).is_err());
    assert!(first_logon_command("first logon.ps1").is_err());
}

#[test]
fn a_generalized_windows_gets_only_its_specialize_and_out_of_box_passes() {
    let given = Answers {
        install: false,
        ..answers()
    };
    let xml = autounattend(&given).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let passes: Vec<&str> = doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name((NS, "settings")))
        .filter_map(|n| n.attribute("pass"))
        .collect();
    assert_eq!(passes, ["specialize", "oobeSystem"]);
    // The disk is never touched, and no image or licence is chosen.
    for absent in [
        "WillWipeDisk",
        "DiskConfiguration",
        "ImageInstall",
        "ProductKey",
    ] {
        assert!(!xml.contains(absent), "{absent}");
    }
    let shell = find(&doc, "specialize", "Microsoft-Windows-Shell-Setup");
    assert_eq!(text(shell, &["ComputerName"]), given.computer_name);
    let oobe = find(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
    assert_eq!(text(oobe, &["AutoLogon", "Username"]), "dsal");
    assert!(xml.contains("<LocalAccount "), "a new account");

    // A template's clone: the account is already there, so it only logs on.
    let existing = Answers {
        install: false,
        create_account: false,
        ..answers()
    };
    let xml = autounattend(&existing).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    assert!(!xml.contains("LocalAccount"));
    assert_eq!(
        text(
            oobe_of(&doc),
            &["UserAccounts", "AdministratorPassword", "Value"]
        ),
        "Pa55-word.x",
        "a generalized Windows Server asks again"
    );
    let oobe = find(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
    assert_eq!(text(oobe, &["AutoLogon", "Username"]), "dsal");
    assert_eq!(
        text(oobe, &["AutoLogon", "Password", "Value"]),
        "Pa55-word.x"
    );
}

#[test]
fn bios_gets_mbr_and_no_drivers_means_no_driver_paths() {
    let mut answers = answers();
    answers.firmware = Firmware::Bios;
    answers.drivers = None;
    answers.edition = "Windows 11 Home".into();
    let xml = autounattend(&answers).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let setup = find(&doc, "windowsPE", "Microsoft-Windows-Setup");
    let disk = child(child(setup, "DiskConfiguration"), "Disk");
    let kinds: Vec<&str> = child(disk, "CreatePartitions")
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|p| text(p, &["Type"]))
        .collect();
    assert_eq!(kinds, ["Primary", "Primary"]);
    assert!(xml.contains("<Active>true</Active>"));
    assert_eq!(
        text(
            child(setup, "ImageInstall"),
            &["OSImage", "InstallTo", "PartitionID"]
        ),
        "2"
    );
    assert!(!xml.contains("PnpCustomizationsWinPE"));
    // Home has no published code, and evaluation media take none: no ProductKey at
    // all (an empty one leaves Setup with "No images are available").
    let user_data = child(setup, "UserData");
    assert!(
        !user_data
            .children()
            .any(|n| n.has_tag_name((NS, "ProductKey")))
    );
    assert_eq!(text(user_data, &["AcceptEula"]), "true");

    // Evaluation media: no key even where Microsoft publishes one for the edition.
    let mut eval = answers.clone();
    eval.edition = "Windows Server 2019 SERVERSTANDARD".into();
    assert!(autounattend(&eval).unwrap().contains("<ProductKey>"));
    eval.evaluation = true;
    let xml = autounattend(&eval).unwrap();
    assert!(!xml.contains("<ProductKey>"));
    assert!(xml.contains("<AcceptEula>true</AcceptEula>"));
}

// UI.24: a Windows installed by hand gets only the driver paths, every version given.
#[test]
fn a_drivers_only_file_lists_the_paths_and_nothing_else() {
    let drivers = Drivers {
        versions: vec!["w11".into(), "2k16".into()],
        folders: vec!["vioscsi".into(), "viostor".into(), "NetKVM".into()],
        letters: vec!['D', 'E'],
    };
    let xml = drivers_only(Arch::Amd64, &drivers).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let passes: Vec<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name((NS, "settings")))
        .filter_map(|n| n.attribute("pass"))
        .collect();
    assert_eq!(passes, ["windowsPE"]);
    let components: Vec<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name((NS, "component")))
        .filter_map(|n| n.attribute("name"))
        .collect();
    assert_eq!(components, ["Microsoft-Windows-PnpCustomizationsWinPE"]);
    let paths: Vec<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name((NS, "Path")))
        .map(|n| n.text().unwrap())
        .collect();
    assert_eq!(paths.len(), 12);
    assert_eq!(paths.first(), Some(&"D:\\vioscsi\\w11\\amd64"));
    assert!(paths.contains(&"E:\\viostor\\2k16\\amd64"));
    // Setup is left to ask: no disk wiped, no account, no licence accepted.
    for word in [
        "DiskConfiguration",
        "UserAccounts",
        "AcceptEula",
        "ProductKey",
    ] {
        assert!(!xml.contains(word), "{word}");
    }
    let mut bad = drivers.clone();
    bad.folders.push("a:b".into());
    assert!(drivers_only(Arch::Amd64, &bad).is_err());
}

#[test]
fn values_are_escaped_or_refused() {
    // An edition name is free text: escaped, and read back as given.
    let mut odd = answers();
    odd.edition = "Windows 11 <Pro> & \"Co\" 'x'".into();
    let xml = autounattend(&odd).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let setup = find(&doc, "windowsPE", "Microsoft-Windows-Setup");
    assert_eq!(
        text(
            child(setup, "ImageInstall"),
            &["OSImage", "InstallFrom", "MetaData", "Value"]
        ),
        odd.edition
    );
    // A password with XML in it is escaped too.
    odd.password = Zeroizing::new("a<b>&c\"".into());
    let xml = autounattend(&odd).unwrap();
    assert!(roxmltree::Document::parse(&xml).is_ok());

    let bad = |change: fn(&mut Answers)| {
        let mut answers = answers();
        change(&mut answers);
        autounattend(&answers).is_err()
    };
    assert!(bad(|a| a.user = "Administrator".into()));
    assert!(bad(|a| a.user = "a b".into()));
    assert!(bad(|a| a.user = "x".repeat(21)));
    assert!(bad(|a| a.computer_name = "12345".into()));
    assert!(bad(|a| a.computer_name = "A".repeat(16)));
    assert!(bad(|a| a.locale = "de_DE".into()));
    assert!(bad(|a| a.ui_language = "english".into()));
    assert!(bad(|a| a.time_zone = "Europe/Berlin".into()));
    assert!(bad(|a| a.product_key = Some("ABCDE-12345".into())));
    assert!(bad(|a| a.password = Zeroizing::new(String::new())));
    assert!(bad(|a| a.password = Zeroizing::new("a\nb".into())));
    assert!(bad(|a| a.edition = "Pro\u{0}".into()));
    assert!(bad(|a| a.first_logon = "C:\\x.ps1".into()));
    assert!(bad(|a| a.first_logon = "it's.ps1".into()));
    assert!(bad(|a| {
        if let Some(d) = a.drivers.as_mut() {
            d.folders.push("..\\'evil".into());
        }
    }));
    assert!(bad(|a| {
        if let Some(d) = a.drivers.as_mut() {
            d.letters.push('x');
        }
    }));
    assert!(bad(|a| {
        if let Some(d) = a.drivers.as_mut() {
            d.versions.push("w11\\..".into());
        }
    }));
    assert!(bad(|a| {
        if let Some(d) = a.drivers.as_mut() {
            d.versions.clear();
        }
    }));
    // The user's own key is used when given.
    let mut own = answers();
    own.product_key = Some("ABCDE-FGHJK-LMNPQ-RSTVW-XYZ23".into());
    assert!(
        autounattend(&own)
            .unwrap()
            .contains("ABCDE-FGHJK-LMNPQ-RSTVW-XYZ23")
    );
}

#[test]
fn passwords_are_random_and_complex() {
    let a = generate_password().unwrap();
    let b = generate_password().unwrap();
    assert_ne!(*a, *b);
    for password in [&a, &b] {
        assert_eq!(password.len(), 20);
        assert!(password.bytes().all(|c| PASSWORD_CHARS.contains(&c)));
        assert!(password.bytes().any(|c| c.is_ascii_uppercase()));
        assert!(password.bytes().any(|c| c.is_ascii_lowercase()));
        assert!(password.bytes().any(|c| c.is_ascii_digit()));
        assert!(password.bytes().any(|c| !c.is_ascii_alphanumeric()));
    }
}

#[test]
fn names_locales_and_zones() {
    assert_eq!(
        computer_name_for("Windows 11 (test) lab"),
        "WINDOWS-11-TEST"
    );
    assert_eq!(computer_name_for("!!!"), "WINDOWS");
    assert_eq!(computer_name_for("2025"), "WINDOWS", "not all digits");
    assert!(
        valid_user("dsal") && valid_user("a.b_c-d") && !valid_user("guest") && !valid_user("x.")
    );
    assert_eq!(locale_from_posix("de_DE.UTF-8").as_deref(), Some("de-DE"));
    assert_eq!(locale_from_posix("en_US").as_deref(), Some("en-US"));
    assert_eq!(
        locale_from_posix("sr_Latn_RS").as_deref(),
        Some("sr-Latn-RS")
    );
    assert_eq!(locale_from_posix("C.UTF-8"), None);
    assert_eq!(locale_from_posix("POSIX"), None);
    assert_eq!(
        windows_zone("Europe/Berlin"),
        Some("W. Europe Standard Time")
    );
    assert_eq!(
        windows_zone("America/New_York"),
        Some("Eastern Standard Time")
    );
    assert_eq!(windows_zone("Asia/Kolkata"), Some("India Standard Time"));
    assert_eq!(windows_zone("Europe/Kyiv"), Some("FLE Standard Time"));
    assert_eq!(windows_zone("UTC"), Some("UTC"));
    assert_eq!(windows_zone("Mars/Olympus"), None);
    // The table is sorted, so the binary search finds everything in it.
    assert!(zones::ZONES.windows(2).all(|w| w[0].0 < w[1].0));
    for &(iana, windows) in zones::ZONES {
        assert_eq!(windows_zone(iana), Some(windows));
    }
    assert_eq!(
        generic_setup_code("windows 11 pro"),
        generic_setup_code("Windows 10 Pro")
    );
    assert_eq!(generic_setup_code("Windows 11 Home"), None);
}

#[test]
fn the_first_logon_script_installs_tools_and_turns_remote_desktop_on() {
    let script =
        first_logon_script("virtio-win-guest-tools.exe", "C:\\ProgramData\\vmtest").unwrap();
    assert!(script.contains("'/install','/quiet','/norestart'"));
    assert!(script.contains("fDenyTSConnections -Value 0"));
    assert!(script.contains("Enable-NetFirewallRule -Group '@FirewallAPI.dll,-28752'"));
    assert!(script.contains("$marker = 'C:\\ProgramData\\vmtest'"));
    assert!(script.contains("Set-State 'done'"));
    assert!(first_logon_script("a'b.exe", "C:\\x").is_err());
    assert!(first_logon_script("tools.exe", "C:\\x'; rm").is_err());
}
