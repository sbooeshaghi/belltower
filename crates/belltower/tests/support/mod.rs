//! Each CLI test talks to its own OpenSci router. No bypass in the product.
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
};

pub struct Account(Child);

impl Drop for Account {
    fn drop(&mut self) {
        self.0.stdin.take();
        let _ = self.0.wait();
    }
}

pub fn login(home: &Path) -> Account {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/routed-host/with_account.py");
    let mut guard = Account(
        Command::new(std::env::var_os("BT_TEST_PYTHON").unwrap_or_else(|| "python3".into()))
            .arg("-B")
            .arg(fixture)
            .arg("--fixture")
            .arg(env!("CARGO_BIN_EXE_belltower"))
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start disposable router"),
    );
    let mut params = String::new();
    let mut reader = BufReader::new(guard.0.stdout.take().unwrap());
    reader.read_line(&mut params).unwrap();
    assert!(
        !params.is_empty(),
        "install deploy/routed-host/requirements.txt and OpenSSL 3 to run the CLI tests"
    );
    std::fs::write(home.join("test-router.json"), params).unwrap();
    guard
}

pub fn authorize(cmd: &mut Command, home: &Path) {
    let values: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(home.join("test-router.json")).unwrap()).unwrap();
    cmd.envs(values);
}
