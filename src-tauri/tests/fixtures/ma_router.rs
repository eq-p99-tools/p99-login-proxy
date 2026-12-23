//! Offline MA contract fixture. Never opens a socket or logs arguments.
use std::{env, fs, io::Write, process::exit};

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let vars: Vec<_> = env::vars_os()
        .filter(|(k, _)| {
            let key = k.to_string_lossy().to_ascii_uppercase();
            key.starts_with("EQ_") || key.starts_with("P99_")
        })
        .collect();
    if args == ["--proxy-login-version"] {
        assert!(vars.is_empty());
        std::io::stdout()
            .write_all(&fs::read("response").unwrap())
            .unwrap();
        return;
    }
    assert_eq!(args.len(), 3);
    assert_eq!(args[0], "--proxy-login");
    assert_eq!(args[1], "--eq-dir");
    assert_eq!(
        args[2],
        env::current_dir().unwrap().join("Sample EQ").as_os_str()
    );
    let value = |k| env::var(k).unwrap();
    assert_eq!(value("EQ_LOGIN_HOST"), "127.0.0.1");
    assert_eq!(value("EQ_ACCOUNT"), "sample");
    assert_eq!(value("EQ_PASSWORD"), "MA1-0123456789ab");
    let (mark, code) = match value("EQ_SERVER").as_str() {
        "Project 1999: Blue (Velious, PvE)" => {
            assert_eq!(value("EQ_CHARACTER"), "Sample");
            assert_eq!(vars.len(), 6);
            (b"B", 0)
        }
        "Project 1999: Green (Velious, PvE)" => {
            assert!(env::var_os("EQ_CHARACTER").is_none());
            assert_eq!(vars.len(), 5);
            (b"G", 10)
        }
        _ => exit(22),
    };
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("calls")
        .unwrap()
        .write_all(mark)
        .unwrap();
    exit(match value("EQ_LOGIN_PORT").as_str() {
        "6123" => code,
        "6124" => 20,
        _ => 22,
    });
}
