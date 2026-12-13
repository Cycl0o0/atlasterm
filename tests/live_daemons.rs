// SPDX-License-Identifier: AGPL-3.0-only
//! Tests against real location daemons. They are ignored by default because
//! they need a running service; see docs/testing.md for a container recipe.
//!
//! ```text
//! ATLASTERM_TEST_GPSD=127.0.0.1:2947 ATLASTERM_TEST_EXPECT=44.8378,-0.5792 \
//!     cargo test --test live_daemons -- --ignored gpsd
//! ATLASTERM_TEST_EXPECT=44.8378,-0.5792 \
//!     cargo test --test live_daemons -- --ignored geoclue
//! ```

use atlasterm::geolocation::{Fix, LocationEvent, Sink};
use atlasterm::utils::LatLon;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn collector() -> (Sink, Arc<Mutex<Vec<LocationEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    (Arc::new(move |ev| e.lock().unwrap().push(ev)), events)
}

async fn first_fix(events: &Arc<Mutex<Vec<LocationEvent>>>, timeout: Duration) -> Fix {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(fix) = events.lock().unwrap().iter().find_map(|e| match e {
            LocationEvent::Fix(f) => Some(f.clone()),
            _ => None,
        }) {
            return fix;
        }
        assert!(tokio::time::Instant::now() < deadline, "no fix; events: {:?}", events.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn check_expected(fix: &Fix) {
    if let Ok(expected) = std::env::var("ATLASTERM_TEST_EXPECT") {
        let expected: LatLon = expected.parse().unwrap();
        let d = atlasterm::utils::geodesy::distance_m(expected, fix.position);
        assert!(d < 50.0, "fix {:?} is {d:.0} m from {expected:?}", fix.position);
    }
}

#[tokio::test]
#[ignore = "needs a running gpsd: set ATLASTERM_TEST_GPSD=host:port"]
async fn gpsd_daemon() {
    let address = std::env::var("ATLASTERM_TEST_GPSD").expect("ATLASTERM_TEST_GPSD");
    let (host, port) = address.rsplit_once(':').unwrap();
    let (sink, events) = collector();
    let task = tokio::spawn(atlasterm::geolocation::gpsd::run(host.to_owned(), port.parse().unwrap(), sink, true));
    let fix = first_fix(&events, Duration::from_secs(30)).await;
    task.abort();
    println!("gpsd fix: {fix:?}");
    check_expected(&fix);
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "needs a GeoClue service that allows the atlasterm desktop id"]
async fn geoclue_daemon() {
    let (sink, events) = collector();
    let task = tokio::spawn(atlasterm::geolocation::geoclue::run(sink));
    let fix = first_fix(&events, Duration::from_secs(30)).await;
    task.abort();
    println!("GeoClue fix: {fix:?}");
    check_expected(&fix);
}
