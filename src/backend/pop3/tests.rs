use super::*;
#[test]
fn refuses_plaintext_and_redacts_password() {
    assert!(Pop3Source::parse("pop3://u:secret@example.net").is_err());
    let source = Pop3Source::parse("pop3s://u:secret@example.net").unwrap();
    assert_eq!(source.port, 995);
    assert!(!source.redacted().contains("secret"));
    assert!(
        Pop3Source::parse("pop3+starttls://u@example.net")
            .unwrap()
            .starttls
    );
    assert_eq!(
        Pop3Source::parse("pop3s://u@example.net/").unwrap().port,
        995
    );
    assert!(Pop3Source::parse("pop3s://u@example.net/INBOX").is_err());
    assert!(Pop3Source::parse("pop3s://u@example.net/?token=secret").is_err());
    assert!(Pop3Source::parse("pop3s://u@example.net/#fragment").is_err());
}
#[test]
fn rejects_duplicate_or_corrupt_uidls() {
    assert!(parse_uidls(b"1 first\r\n2 first\r\n").is_err());
    assert!(parse_uidls(b"1 one\r\n1 two\r\n").is_err());
    assert!(parse_uidls(b"0 zero\r\n").is_err());
    assert_eq!(parse_uidls(b"1 stable\r\n2 other\r\n").unwrap().len(), 2);
}
#[test]
fn dot_stuffed_multiline_is_restored_and_bounded() {
    struct Fake {
        input: io::Cursor<Vec<u8>>,
    }
    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }
    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut stream = Fake {
        input: io::Cursor::new(b"one\r\n..two\r\n.\r\n".to_vec()),
    };
    assert_eq!(
        Pop3Backend::multiline(&mut stream, 32).unwrap(),
        b"one\r\n.two\r\n"
    );
    let mut small = Fake {
        input: io::Cursor::new(b"big\r\n.\r\n".to_vec()),
    };
    assert!(Pop3Backend::multiline(&mut small, 3).is_err());
}
#[test]
fn failed_stls_never_sends_credentials_over_plaintext() {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let peer = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream.write_all(b"+OK ready\r\n").unwrap();
        let mut line = Vec::new();
        let mut byte = [0_u8; 1];
        while !line.ends_with(b"\r\n") && line.len() < 128 {
            stream.read_exact(&mut byte).unwrap();
            line.push(byte[0]);
        }
        stream.write_all(b"-ERR no STLS\r\n").unwrap();
        assert_eq!(line, b"STLS\r\n");
    });
    let source = Pop3Source::parse(&format!(
        "pop3+starttls://someone:verysecret@127.0.0.1:{port}"
    ))
    .unwrap();
    let mut backend = Pop3Backend::new(source, None, None);
    assert!(backend.connect().is_err());
    peer.join().unwrap();
}

#[test]
fn local_seen_state_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("seen.json");
    let source = Pop3Source::parse("pop3s://person@example.net").unwrap();
    let mut backend = Pop3Backend::new(source.clone(), None, Some(file.clone()));
    backend.seen.insert("stable-uidl".into());
    backend.persist_seen().unwrap();
    let reopened = Pop3Backend::new(source, None, Some(file));
    assert!(reopened.seen.contains("stable-uidl"));
}
