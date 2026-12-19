//! The host's end of the network checks: `U` + a 64-bit length takes that many bytes
//! and answers one byte; `D` + a length sends that many zero bytes. One thread per
//! connection; lengths are capped, and anything else closes the connection.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

/// The most bytes one request moves.
const MAX_BYTES: u64 = 4 << 30;
const CHUNK: usize = 1 << 20;

/// Listens on `address` (port 0 picks one) in a thread of its own; returns where.
pub fn start(address: SocketAddr) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind(address)?;
    let bound = listener.local_addr()?;
    thread::spawn(move || {
        for connection in listener.incoming().flatten() {
            thread::spawn(move || {
                let _ = serve(connection);
            });
        }
    });
    Ok(bound)
}

fn serve(mut connection: TcpStream) -> io::Result<()> {
    connection.set_read_timeout(Some(Duration::from_secs(120)))?;
    connection.set_write_timeout(Some(Duration::from_secs(120)))?;
    let mut request = [0u8; 9];
    connection.read_exact(&mut request)?;
    let [kind, length @ ..] = request;
    let length = u64::from_be_bytes(length);
    if length > MAX_BYTES {
        return Ok(());
    }
    let mut buffer = vec![0u8; CHUNK];
    match kind {
        b'U' => {
            let mut left = length;
            while left > 0 {
                let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
                let read = connection.read(buffer.get_mut(..want).unwrap_or_default())?;
                if read == 0 {
                    return Ok(());
                }
                left -= read as u64;
            }
            connection.write_all(b"k")
        }
        b'D' => {
            let mut left = length;
            while left > 0 {
                let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
                connection.write_all(buffer.get(..want).unwrap_or_default())?;
                left -= want as u64;
            }
            connection.flush()
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn uploads_are_answered_and_downloads_sent() {
        let address = start("127.0.0.1:0".parse().unwrap()).unwrap();
        let mut up = TcpStream::connect(address).unwrap();
        up.write_all(b"U").unwrap();
        up.write_all(&3_000_000u64.to_be_bytes()).unwrap();
        up.write_all(&vec![1u8; 3_000_000]).unwrap();
        let mut answer = [0u8; 1];
        up.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"k");

        let mut down = TcpStream::connect(address).unwrap();
        down.write_all(b"D").unwrap();
        down.write_all(&2_500_000u64.to_be_bytes()).unwrap();
        let mut got = Vec::new();
        down.read_to_end(&mut got).unwrap();
        assert_eq!(got.len(), 2_500_000);

        let mut greedy = TcpStream::connect(address).unwrap();
        greedy.write_all(b"D").unwrap();
        greedy.write_all(&u64::MAX.to_be_bytes()).unwrap();
        let mut nothing = Vec::new();
        greedy.read_to_end(&mut nothing).unwrap();
        assert!(nothing.is_empty(), "too much is refused");
    }
}
