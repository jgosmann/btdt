use crate::cache_fixture::CacheFixture;
use biscuit_auth::PrivateKey;
use biscuit_auth::macros::biscuit;
use btdt::test_util::fs_spec::{DirSpec, FileSpec, Node};
use btdt_server_lib::test_server::{BtdtTestServer, CERTIFICATE_PEM, CERTIFICATE_PKCS12};
use serial_test::serial;
use std::collections::BTreeMap;
use std::fs;
use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use tempfile::{NamedTempFile, TempDir, tempdir};

pub mod cache_fixture;

#[test]
fn test_cmd() {
    let cache_fixture = CacheFixture::new().unwrap();
    for test_dir in [
        "clean-supports-human-units.in",
        "restore-first-matched-key.in",
        "restore-first-matched-key-comma-separated.in",
        "restore-non-existent-key.in",
        "restore-primary-key.in",
        "restore-success-rc-on-any-key.in",
    ] {
        cache_fixture
            .copy_to(PathBuf::from("tests/cli").join(test_dir).join("cache"))
            .unwrap();
    }
    trycmd::TestCases::new()
        .case("tests/cli/*.md")
        .case("tests/cli/*.toml")
        .run();
}

#[test]
fn test_roundtrip() {
    let tempdir = tempdir().unwrap();
    let cache_path = tempdir.path().join("cache");
    let source_path = tempdir.path().join("source-root");
    let destination_paths = [
        tempdir.path().join("destination-root-0"),
        tempdir.path().join("destination-root-1"),
        tempdir.path().join("destination-root-2"),
    ];

    let spec = DirSpec::create_unix_fixture();
    spec.create(source_path.as_ref()).unwrap();
    fs::create_dir(&cache_path).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
        .arg("store")
        .arg("--cache")
        .arg(cache_path.to_str().unwrap())
        .arg("--keys")
        .arg("cache-key-0")
        .arg("--keys")
        .arg("cache-key-1,,cache-key-2")
        .arg(&source_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "store failed, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (i, destination_path) in destination_paths.iter().enumerate() {
        let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
            .arg("restore")
            .arg("--cache")
            .arg(cache_path.to_str().unwrap())
            .arg("--keys")
            .arg(format!("cache-key-{}", i))
            .arg(&destination_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "restore failed, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(spec.compare_with(&destination_path).unwrap(), vec![]);
    }
}

#[test]
fn test_roundtrip_compressed() {
    let tempdir = tempdir().unwrap();
    let cache_path = tempdir.path().join("cache");
    let source_path = tempdir.path().join("source-root");
    let destination_paths = [
        tempdir.path().join("destination-root-0"),
        tempdir.path().join("destination-root-1"),
        tempdir.path().join("destination-root-2"),
    ];

    let spec = DirSpec::create_unix_fixture();
    spec.create(source_path.as_ref()).unwrap();
    fs::create_dir(&cache_path).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
        .arg("store")
        .arg("--cache")
        .arg(cache_path.to_str().unwrap())
        .arg("--compression")
        .arg("brotli")
        .arg("--keys")
        .arg("cache-key-0")
        .arg("--keys")
        .arg("cache-key-1,,cache-key-2")
        .arg(&source_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "store failed, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (i, destination_path) in destination_paths.iter().enumerate() {
        let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
            .arg("restore")
            .arg("--cache")
            .arg(cache_path.to_str().unwrap())
            .arg("--keys")
            .arg(format!("cache-key-{}", i))
            .arg(&destination_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "restore failed, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(spec.compare_with(&destination_path).unwrap(), vec![]);
    }
}

#[test]
fn test_include_and_exclude_args() {
    let tempdir = tempdir().unwrap();
    let cache_path = tempdir.path().join("cache");
    let source_path = tempdir.path().join("source-root");
    let destination_path = tempdir.path().join("destination-root");

    let spec = DirSpec {
        permissions: Permissions::from_mode(0o755),
        children: [(
            "dir".to_string(),
            Box::new(DirSpec {
                permissions: Permissions::from_mode(0o755),
                children: [
                    (
                        "included-file".to_string(),
                        Box::new(FileSpec::default()) as Box<dyn Node>,
                    ),
                    (
                        "excluded-file".to_string(),
                        Box::new(FileSpec::default()) as Box<dyn Node>,
                    ),
                ]
                .into_iter()
                .collect(),
            }) as Box<dyn Node>,
        )]
        .into_iter()
        .collect(),
    };
    let expected = DirSpec {
        permissions: Permissions::from_mode(0o755),
        children: [(
            "dir".to_string(),
            Box::new(DirSpec {
                permissions: Permissions::from_mode(0o755),
                children: [(
                    "included-file".to_string(),
                    Box::new(FileSpec::default()) as Box<dyn Node>,
                )]
                .into_iter()
                .collect(),
            }) as Box<dyn Node>,
        )]
        .into_iter()
        .collect(),
    };

    spec.create(source_path.as_ref()).unwrap();
    fs::create_dir(&cache_path).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
        .arg("store")
        .arg("--cache")
        .arg(cache_path.to_str().unwrap())
        .arg("--exclude")
        .arg("dir/*")
        .arg("--exclude")
        .arg("!included-file")
        .arg("--keys")
        .arg("cache-key")
        .arg(&source_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "store failed, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    println!("{}", String::from_utf8_lossy(&output.stdout));

    let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
        .arg("restore")
        .arg("--cache")
        .arg(cache_path.to_str().unwrap())
        .arg("--keys")
        .arg("cache-key")
        .arg(&destination_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "restore failed, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(expected.compare_with(&destination_path).unwrap(), vec![]);
}

struct AuthData {
    _key_dir: TempDir,
    key_path: PathBuf,
    token_path: PathBuf,
}

impl Default for AuthData {
    fn default() -> Self {
        let key_dir = tempdir().unwrap();
        let key_path = key_dir.path().join("private_key.pem");
        let private_key = PrivateKey::new();
        let mut keyfile = OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(&key_path)
            .unwrap();
        keyfile
            .write_all(private_key.to_private_key_pem().unwrap().as_bytes())
            .unwrap();

        let token = biscuit!("").build(&private_key).unwrap();
        let token_path = key_dir.path().join("token-file");
        let mut token_file = OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(&token_path)
            .unwrap();
        token_file
            .write_all(token.to_base64().unwrap().as_bytes())
            .unwrap();

        Self {
            _key_dir: key_dir,
            key_path,
            token_path,
        }
    }
}

#[test]
#[serial]
fn test_remote_roundtrip() {
    let auth_data = AuthData::default();

    let server = BtdtTestServer::new(&BTreeMap::from([(
        "BTDT_AUTH_PRIVATE_KEY".into(),
        auth_data.key_path.to_str().unwrap().to_string(),
    )]))
    .wait_until_ready()
    .unwrap();
    let cache_url = server.base_url().join("api/caches/test-cache").unwrap();

    let tempdir = tempdir().unwrap();
    let source_path = tempdir.path().join("source-root");
    let destination_paths = [
        tempdir.path().join("destination-root-0"),
        tempdir.path().join("destination-root-1"),
        tempdir.path().join("destination-root-2"),
    ];

    let spec = DirSpec::create_unix_fixture();
    spec.create(source_path.as_ref()).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
        .arg("store")
        .arg("--cache")
        .arg(cache_url.as_str())
        .arg("--auth-token-file")
        .arg(&auth_data.token_path)
        .arg("--keys")
        .arg("cache-key-0")
        .arg("--keys")
        .arg("cache-key-1,,cache-key-2")
        .arg(&source_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "store failed, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (i, destination_path) in destination_paths.iter().enumerate() {
        let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
            .arg("restore")
            .arg("--cache")
            .arg(cache_url.as_str())
            .arg("--auth-token-file")
            .arg(&auth_data.token_path)
            .arg("--keys")
            .arg(format!("cache-key-{}", i))
            .arg(&destination_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "restore failed, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(spec.compare_with(&destination_path).unwrap(), vec![]);
    }
}

#[test]
#[serial]
fn test_remote_with_custom_tls_root_cert() {
    let auth_data = AuthData::default();

    let mut tmp_cert_file = NamedTempFile::new().unwrap();
    tmp_cert_file.write_all(CERTIFICATE_PKCS12).unwrap();

    let mut tmp_root_cert_file = NamedTempFile::new().unwrap();
    tmp_root_cert_file.write_all(CERTIFICATE_PEM).unwrap();

    let env = BTreeMap::from([
        (
            "BTDT_AUTH_PRIVATE_KEY".into(),
            auth_data.key_path.to_str().unwrap().to_string(),
        ),
        (
            "BTDT_TLS_KEYSTORE".to_string(),
            tmp_cert_file.path().to_str().unwrap().to_string(),
        ),
        (
            "BTDT_TLS_KEYSTORE_PASSWORD".to_string(),
            "password".to_string(),
        ),
    ]);
    let server = BtdtTestServer::new(&env).wait_until_ready().unwrap();
    let cache_url = server.base_url().join("api/caches/test-cache").unwrap();

    let output_dir = tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_btdt"))
        .arg("restore")
        .arg("--root-cert")
        .arg(tmp_root_cert_file.path())
        .arg("--cache")
        .arg(cache_url.as_str())
        .arg("--auth-token-file")
        .arg(&auth_data.token_path)
        .arg("--keys")
        .arg("cache-key")
        .arg(output_dir.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(4),
        "unexpected return code: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
