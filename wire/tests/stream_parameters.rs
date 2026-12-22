#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Server(Child, std::path::PathBuf);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_file(self.1.join("private/mysql.sock"));
        let _ = std::fs::remove_dir(self.1.join("private"));
        let _ = std::fs::remove_dir(&self.1);
    }
}
fn read(s: &mut UnixStream) -> Vec<u8> {
    let mut header = [0; 4];
    s.read_exact(&mut header).unwrap();
    header[3] = 0;
    let mut body = vec![0; u32::from_le_bytes(header) as usize];
    s.read_exact(&mut body).unwrap();
    body
}
fn send(s: &mut UnixStream, seq: u8, body: &[u8]) {
    let mut header = (body.len() as u32).to_le_bytes();
    header[3] = seq;
    s.write_all(&header).unwrap();
    s.write_all(body).unwrap();
}
#[test]
fn execute_streamed_text_then_reuse_reset_and_close_statement() {
    let dir = std::env::temp_dir().join(format!("mylite-stream-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_mylite-wire"))
        .arg(dir.join("private")).arg("8.4").stdout(Stdio::piped()).spawn().unwrap();
    let mut server = Server(child, dir);
    let mut path = String::new();
    BufReader::new(server.0.stdout.take().unwrap()).read_line(&mut path).unwrap();
    let mut s = UnixStream::connect(path.trim()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(read(&mut s)[0], 10);
    let mut auth = vec![0; 32];
    auth[8] = 45;
    auth.extend(b"root\0\0");
    send(&mut s, 1, &auth);
    assert_eq!(read(&mut s)[0], 0);
    send(&mut s, 0, b"\x16SELECT ? AS txt");
    let header = read(&mut s);
    assert_eq!(header[0], 0);
    for at in [7, 5] {
        let count = u16::from_le_bytes([header[at], header[at+1]]);
        for _ in 0..count {
            read(&mut s);
        }
        if count > 0 {
            assert_eq!(read(&mut s)[0], 254);
        }
    }
    let command = |s: &mut UnixStream, cmd: u8, rest: &[u8]| {
        let mut packet = vec![cmd];
        packet.extend(&header[1..5]);
        packet.extend(rest);
        send(s, 0, &packet);
    };
    let result = |s: &mut UnixStream, text: &str| {
        assert_eq!(read(s), [1]);
        read(s);
        assert_eq!(read(s)[0], 254);
        let mut row = vec![0, 0, text.len() as u8];
        row.extend(text.as_bytes());
        assert_eq!(read(s), row);
        assert_eq!(read(s)[0], 254);
    };
    command(&mut s, 24, &[0, 0, 0xe8]);
    command(&mut s, 24, &[0, 0, 0x8c, 0xb6]);
    command(&mut s, 23, &[0, 1, 0, 0, 0, 0, 1, 253, 0]);
    result(&mut s, "茶");
    command(&mut s, 23, &[0, 1, 0, 0, 0, 0, 0, 1, b'x']);
    result(&mut s, "x");
    command(&mut s, 24, &[1, 0, 1]);
    command(&mut s, 23, &[0, 1, 0, 0, 0, 0, 0]);
    assert_eq!(&read(&mut s)[..3], &[255, 186, 4]);
    command(&mut s, 24, &[0, 0, b'a']);
    command(&mut s, 26, &[]);
    assert_eq!(read(&mut s)[0], 0);
    command(&mut s, 23, &[0, 1, 0, 0, 0, 0, 0, 1, b'y']);
    result(&mut s, "y");
    command(&mut s, 25, &[]);
    send(&mut s, 0, &[14]);
    assert_eq!(read(&mut s)[0], 0);
}
