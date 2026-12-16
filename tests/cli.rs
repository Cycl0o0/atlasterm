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

/// Keys of the right form that belong to nobody.
const HERE_KEY: &str = "Zx3kQ9-a_bCdEfGhIjKlMnOpQrStUvWxYz012345678";
const TOMTOM_KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz012345";
const ESRI_KEY: &str = "NotAKeyxy0Zw9-v_u8.Tt7Ss6Rr5Qq4Pp3Oo2Nn1Mm0LlKkJjIiHhGgFfEeDdCcBbAa";

#[test]
fn the_map_service_is_chosen_with_its_credentials() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("here.api"), format!("# my key\n{HERE_KEY}\n")).unwrap();
    // HERE's categories come with the program: no request is made.
    atlasterm(dir.path())
        .args(["--service", "here", "categories"])
        .assert()
        .success()
        .stdout(predicate::str::contains("100-1100"))
        .stdout(predicate::str::contains("Coffee-Tea"))
        .stderr(predicate::str::is_empty());
    // Mapbox is configured but only HERE has credentials: HERE is used,
    // and that is said, never with the key.
    atlasterm(dir.path())
        .args(["categories", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"id\": \"100-1100\""))
        .stderr(predicate::str::contains("No Mapbox token file found: using HERE for this session"))
        .stderr(predicate::str::contains(HERE_KEY).not());
    // A service asked for by name is not replaced by another.
    atlasterm(dir.path())
        .args(["--service", "mapbox", "categories"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no Mapbox token file found"))
        .stderr(predicate::str::contains("--service or map.service"));
    atlasterm(dir.path())
        .args(["--service", "tomtom", "categories"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no TomTom key file found"))
        .stderr(predicate::str::contains("tomtom.api"));
    // TomTom's kinds of places, with the key file named on the command line.
    let key = dir.path().join("elsewhere.key");
    std::fs::write(&key, TOMTOM_KEY).unwrap();
    atlasterm(dir.path())
        .args(["--service", "tomtom", "--tomtom-key-file"])
        .arg(&key)
        .args(["categories"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pharmacy"));
    atlasterm(dir.path())
        .args(["--service", "tomtom", "--tomtom-key-file", "missing.key", "categories"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no TomTom key file found (looked in: missing.key)"));
    // The service's name, a key of the wrong form, a style of another
    // service: each is refused with its reason.
    atlasterm(dir.path())
        .args(["--service", "google", "categories"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("mapbox, here, tomtom or esri"));
    std::fs::write(dir.path().join("tomtom.api"), "your_tomtom_api_key\n").unwrap();
    atlasterm(dir.path())
        .args(["--service", "tomtom", "categories"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("example placeholder"));
    atlasterm(dir.path())
        .args(["--service", "here", "--style", "mapbox/dark-v11"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("invalid HERE style"));
    // Esri's categories come with the program too, by their English names.
    atlasterm(dir.path())
        .args(["--service", "esri", "categories"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no Esri key file found"))
        .stderr(predicate::str::contains("arcgis.api"));
    let esri_key = dir.path().join("arcgis.key");
    std::fs::write(&esri_key, format!("{ESRI_KEY}\n")).unwrap();
    atlasterm(dir.path())
        .args(["--service", "arcgis", "--esri-key-file"])
        .arg(&esri_key)
        .args(["categories", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"id\": \"Coffee Shop\""))
        .stderr(predicate::str::contains(ESRI_KEY).not());
    atlasterm(dir.path())
        .args(["--service", "esri", "--esri-key-file"])
        .arg(&esri_key)
        .args(["--style", "here/explore.day"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("invalid Esri style"));
    // Routes between coordinates need no credentials; the service that
    // plans them is not reached in this test: only the mode is checked.
    atlasterm(dir.path())
        .args(["--service", "tomtom", "--tomtom-key-file"])
        .arg(&key)
        .args(["route", "44.8378,-0.5792", "44.8259,-0.5566", "--mode", "driving-traffic"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("live traffic needs the routing of Mapbox, HERE or Esri"));
}
