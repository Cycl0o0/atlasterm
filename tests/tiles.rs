// SPDX-License-Identifier: AGPL-3.0-only
//! Tile pipeline: download, validation, decoding, disk cache, deduplication
//! and assembly, against a mock tile server serving generated images.

use atlasterm::api::mapbox::{AccessToken, MapboxClient};
use atlasterm::map::cache::DiskCache;
use atlasterm::map::compose;
use atlasterm::map::projection::TileId;
use atlasterm::map::raster::TileImage;
use atlasterm::map::tiles::{NetworkState, Notify, TileKind, TileLoaded, TileManager, TileSource};
use atlasterm::map::viewport::{RasterSpec, Viewport};
use atlasterm::utils::LatLon;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "pk.eyJ1IjoidGVzdCIsImEiOiJ0ZXN0In0.dGVzdC1zaWduYXR1cmU";

/// A 512×512 PNG filled with one color.
fn png(color: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(512, 512, image::Rgb(color));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

fn tile_response(color: [u8; 3]) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_raw(png(color), "image/png")
        .insert_header("cache-control", "max-age=43200,s-maxage=7200")
}

struct Harness {
    manager: TileManager<TileSource>,
    rx: mpsc::UnboundedReceiver<TileLoaded<TileImage>>,
    disk: Arc<DiskCache>,
}

fn harness(server: &MockServer, disk: Arc<DiskCache>) -> Harness {
    let client =
        MapboxClient::with_base_url(AccessToken::parse(TOKEN).unwrap(), Duration::from_secs(5), &server.uri()).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let notify: Notify<TileImage> = Arc::new(move |loaded| {
        let _ = tx.send(loaded);
    });
    let source = TileSource::new(atlasterm::api::ServiceKind::Mapbox, "mapbox/streets-v12", false, "en");
    Harness { manager: TileManager::new(Some(client.into()), Some(disk.clone()), source, notify), rx, disk }
}

fn disk(dir: &tempfile::TempDir) -> Arc<DiskCache> {
    Arc::new(DiskCache::new(dir.path().join("tiles"), 64 << 20, Duration::from_secs(3_600)))
}

async fn wait_for(h: &mut Harness, count: usize) -> Vec<TileLoaded<TileImage>> {
    let mut out = Vec::new();
    while out.len() < count {
        let loaded = tokio::time::timeout(Duration::from_secs(10), h.rx.recv()).await.expect("tile in time").unwrap();
        out.push(loaded);
    }
    out
}

#[tokio::test]
async fn downloads_decodes_caches_and_assembles_tiles() {
    let server = MockServer::start().await;
    // Four tiles of the 2×2 world at zoom 1, each with its own color.
    let colors = [[200, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0]];
    for (i, color) in colors.iter().enumerate() {
        let (x, y) = (i % 2, i / 2);
        Mock::given(method("GET"))
            .and(path(format!("/styles/v1/mapbox/streets-v12/tiles/512/1/{x}/{y}")))
            .respond_with(tile_response(*color))
            .expect(1) // deduplicated and cached: exactly one request each
            .mount(&server)
            .await;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(&server, disk(&dir));
    let view = Viewport::new(LatLon { lat: 0.0, lon: 0.0 }, 2.0);
    let spec = RasterSpec { width: 64, height: 64, scale: 1.0 };

    let first = compose::compose(&view, spec, 512, 22, &mut |id| h.manager.get(id), [0, 0, 0], [9, 9, 9]);
    assert_eq!(first.visible.len(), 4);
    assert_eq!(first.missing, 4);
    assert_eq!(first.frame.get(10, 10), [9, 9, 9], "placeholder while loading");
    h.manager.request(&first.visible);
    // Requesting again while in flight must not start new downloads.
    h.manager.request(&first.visible);
    assert_eq!(h.manager.state(), NetworkState::Loading(4));
    for loaded in wait_for(&mut h, 4).await {
        assert!(loaded.result.is_ok());
        assert!(h.manager.on_loaded(loaded));
    }
    assert_eq!(h.manager.state(), NetworkState::Idle);

    let done = compose::compose(&view, spec, 512, 22, &mut |id| h.manager.get(id), [0, 0, 0], [9, 9, 9]);
    assert_eq!(done.missing, 0);
    // The world center is where the four tiles meet: each quadrant of the
    // frame shows its tile, with no gap at the seams.
    assert_eq!(done.frame.get(31, 31), [200, 0, 0]);
    assert_eq!(done.frame.get(32, 31), [0, 200, 0]);
    assert_eq!(done.frame.get(31, 32), [0, 0, 200]);
    assert_eq!(done.frame.get(32, 32), [200, 200, 0]);

    // Every tile was written to the disk cache with its original bytes.
    let key = h.manager.source().cache_key();
    for (i, color) in colors.iter().enumerate() {
        let id = TileId { z: 1, x: (i % 2) as u32, y: (i / 2) as u32 };
        assert_eq!(h.disk.get(&key, id).unwrap(), png(*color));
    }

    // A new manager with the same cache does not hit the network (the
    // mocks expect a single request each).
    let mut again = harness(&server, h.disk.clone());
    again.manager.request(&done.visible);
    for loaded in wait_for(&mut again, 4).await {
        assert!(loaded.result.is_ok(), "served from the disk cache");
    }
}

#[tokio::test]
async fn rejects_invalid_tiles_and_reports_failures() {
    let server = MockServer::start().await;
    Mock::given(path_regex(r"/tiles/512/2/0/0$"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"<html>oops</html>".to_vec(), "text/html"))
        .mount(&server)
        .await;
    Mock::given(path_regex(r"/tiles/512/2/1/0$"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG broken".to_vec(), "image/png"))
        .mount(&server)
        .await;
    Mock::given(path_regex(r"/tiles/512/2/2/0$"))
        .respond_with(ResponseTemplate::new(500).set_body_string("internal error"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(&server, disk(&dir));
    let ids = [TileId { z: 2, x: 0, y: 0 }, TileId { z: 2, x: 1, y: 0 }, TileId { z: 2, x: 2, y: 0 }];
    h.manager.request(&ids);
    for loaded in wait_for(&mut h, 3).await {
        assert!(loaded.result.is_err(), "{:?}", loaded.id);
        h.manager.on_loaded(loaded);
    }
    assert!(matches!(h.manager.state(), NetworkState::Error(_)));
    // Failed tiles are not retried immediately (back-off).
    h.manager.request(&ids);
    assert!(matches!(h.manager.state(), NetworkState::Error(_)));
    // Nothing invalid reached the disk cache.
    let key = h.manager.source().cache_key();
    assert!(ids.iter().all(|id| h.disk.get(&key, *id).is_none()));
}

#[tokio::test]
async fn tiles_leaving_the_view_are_not_downloaded() {
    let server = MockServer::start().await;
    Mock::given(path_regex(r"/tiles/512/"))
        .respond_with(tile_response([1, 2, 3]).set_delay(Duration::from_millis(300)))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(&server, disk(&dir));
    // More tiles than download slots, then the view moves elsewhere.
    let many: Vec<TileId> = (0..20).map(|x| TileId { z: 6, x, y: 10 }).collect();
    h.manager.request(&many);
    h.manager.request(&[TileId { z: 6, x: 40, y: 40 }]);
    let results = wait_for(&mut h, 21).await;
    let cancelled =
        results.iter().filter(|l| matches!(l.result, Err(atlasterm::map::tiles::TileFailure::Cancelled))).count();
    assert!(cancelled >= 12, "queued downloads for hidden tiles are skipped ({cancelled})");
    let requests = server.received_requests().await.unwrap().len();
    assert!(requests <= 9, "{requests} requests");
}
