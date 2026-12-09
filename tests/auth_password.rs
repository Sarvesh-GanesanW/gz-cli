//! `gz auth password` refusals that happen before any Cognito call. The
//! Cognito calls themselves are tested against a stub in
//! src/cmd/auth/password.rs. The profile's pool is in a region that does not
//! exist, so even a regression could not reach a real user pool.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn config_dir(name: &str, profile: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-auth-password-{}-{name}", std::process::id()));
    std::fs::create_dir_all(dir.join("gz")).unwrap();
    std::fs::write(dir.join("gz/config.toml"), profile).unwrap();
    dir
}

fn gz(dir: &Path, args: &[&str], input: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    for var in [
        "GZ_TOKEN",
        "GZ_HOST",
        "GZ_CLIENT",
        "GZ_SITE",
        "GZ_DOMAIN",
        "GZ_AUTH_HOST",
        "GZ_API_KEY",
        "GZ_PROFILE",
    ] {
        cmd.env_remove(var);
    }
    let mut child = cmd
        .env("XDG_CONFIG_HOME", dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

const SIGNED_IN: &str = r#"current_profile = "default"

[profiles.default]
client = "stage"
domain = "example.test"
site = "acme"
token = "eyJ.header.payload.sig"
refresh_token = "refresh"
username = "ana"
cognito_pool_id = "zz-nowhere-9_pool"
cognito_client_id = "client123"
"#;

#[test]
fn a_weak_new_password_is_refused_before_signing_in() {
    let dir = config_dir("weak", SIGNED_IN);

    let out = gz(
        &dir,
        &["auth", "password", "--password-stdin"],
        "Old-Passw0rd!x\nshortpass\nshortpass\n",
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("shorter than 12 characters"), "{stderr}");
    assert!(stderr.contains("lacks an upper-case letter"), "{stderr}");
    let config = std::fs::read_to_string(dir.join("gz/config.toml")).unwrap();
    assert!(
        config.contains("token = \"eyJ.header.payload.sig\""),
        "session untouched"
    );
}

#[test]
fn needs_a_cognito_sign_in() {
    let dir = config_dir(
        "api-key",
        "current_profile = \"default\"\n\n[profiles.default]\nclient = \"stage\"\nsite = \"acme\"\napi_key = \"sk_test_123\"\n",
    );

    let out = gz(
        &dir,
        &["auth", "password", "--password-stdin"],
        "Old-Passw0rd!x\nN3w-Passw0rd!x\nN3w-Passw0rd!x\n",
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("run `gz auth login` first"), "{stderr}");
}

#[test]
fn the_passwords_never_reach_the_output() {
    let dir = config_dir("quiet", SIGNED_IN);

    let out = gz(
        &dir,
        &["auth", "password", "--password-stdin"],
        "Old-Passw0rd!x\nN3w-Passw0rd!x\nDifferent-Passw0rd!x\n",
    );

    assert!(!out.status.success());
    let all = [out.stdout.as_slice(), out.stderr.as_slice()].concat();
    let printed = String::from_utf8_lossy(&all);
    assert!(
        printed.contains("the two new passwords on stdin differ"),
        "{printed}"
    );
    for secret in ["Old-Passw0rd!x", "N3w-Passw0rd!x", "Different-Passw0rd!x"] {
        assert!(!printed.contains(secret), "{printed}");
    }
}
