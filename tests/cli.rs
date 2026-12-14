// SPDX-License-Identifier: AGPL-3.0-only
//! The command-line interface of the built binary.

use assert_cmd::Command;
use predicates::prelude::*;

fn atlasterm(dir: &std::path::Path) -> Command {
    let mut cmd = Command::cargo_bin("atlasterm").unwrap();
    // Isolate from the user's configuration, cache and token.
    cmd.current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("APPDATA", dir.join("appdata"))
        .env("LOCALAPPDATA", dir.join("localappdata"));
    cmd
}

#[test]
fn help_and_version() {
    let dir = tempfile::tempdir().unwrap();
    atlasterm(dir.path())
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--geocode <QUERY>"))
        .stdout(predicate::str::contains("--reverse-geocode <LAT,LON>"))
        .stdout(predicate::str::contains("--location <LAT,LON>"));
    atlasterm(dir.path())
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with(format!("atlasterm {}", env!("CARGO_PKG_VERSION"))));
}

#[test]
fn missing_token_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    atlasterm(dir.path())
        .args(["--geocode", "Paris"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no Mapbox token file found"))
        .stderr(predicate::str::contains("mapbox.api"));
}

#[test]
fn placeholder_and_malformed_tokens_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mapbox.api"), "pk.your_mapbox_public_token\n").unwrap();
    atlasterm(dir.path())
        .args(["--reverse-geocode", "44.8378,-0.5792"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("example placeholder"));
    std::fs::write(dir.path().join("mapbox.api"), "not a token\n").unwrap();
    atlasterm(dir.path())
        .args(["--reverse-geocode", "44.8378,-0.5792"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("malformed"));
}

#[test]
fn invalid_configuration_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("bad.toml");
    std::fs::write(&config, "[map]\ndefault_zoom = 99\n").unwrap();
    atlasterm(dir.path())
        .args(["--config", config.to_str().unwrap(), "--geocode", "x"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("default_zoom"));
    atlasterm(dir.path())
        .args(["--config", "does-not-exist.toml"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn invalid_arguments_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    atlasterm(dir.path()).args(["--location", "91,0"]).assert().failure().stderr(predicate::str::contains("latitude"));
    atlasterm(dir.path())
        .args(["--renderer", "vga"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown renderer"));
    atlasterm(dir.path())
        .args(["--style", "streets"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("owner/style_id"));
}

#[test]
fn commands_without_a_token() {
    let dir = tempfile::tempdir().unwrap();
    // Links need no service.
    atlasterm(dir.path())
        .args(["link", "https://www.openstreetmap.org/#map=16/44.8378/-0.5792", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"lat\": 44.8378"))
        .stdout(predicate::str::contains("https://maps.apple.com/?ll=44.8378,-0.5792"));
    atlasterm(dir.path())
        .args(["link", "44.8378,-0.5792", "--format", "geo"])
        .assert()
        .success()
        .stdout("geo:44.8378,-0.5792\n");
    // Favorites round trip through GPX.
    let gpx = dir.path().join("in.gpx");
    std::fs::write(
        &gpx,
        r#"<gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="44.8411" lon="-0.5704"><name>Bourse</name></wpt></gpx>"#,
    )
    .unwrap();
    atlasterm(dir.path()).args(["favorites", "import"]).arg(&gpx).assert().success().stdout("Imported 1 favorite\n");
    atlasterm(dir.path())
        .args(["favorites", "export", "--format", "gpx"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<name>Bourse</name>"));
    // Searching needs the token, and says so.
    atlasterm(dir.path())
        .args(["geocode", "Paris", "--json"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no Mapbox token file found"));
}

#[test]
fn skill_and_option_checks() {
    let dir = tempfile::tempdir().unwrap();
    atlasterm(dir.path()).arg("skill").assert().success().stdout(predicate::str::starts_with("---\nname: atlasterm\n"));
    let target = dir.path().join("skills");
    atlasterm(dir.path()).args(["skill", "install", "--dir"]).arg(&target).assert().success();
    assert!(target.join("atlasterm/SKILL.md").is_file());
    assert!(target.join("atlasterm/references/json-output.md").is_file());
    // Map options belong to the map.
    atlasterm(dir.path())
        .args(["--zoom", "3", "locate"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--zoom applies to the interactive map"));
}
