// SPDX-License-Identifier: AGPL-3.0-only
//! Short map links are resolved by reading one redirect, without following
//! it (against a local mock server standing in for maps.app.goo.gl).

use atlasterm::links;
use std::time::Duration;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn resolves_short_links_by_their_redirect() {
    let server = MockServer::start().await;
    let target =
        "https://www.google.com/maps/place/Place+de+la+Bourse/@44.84,-0.57,17z/data=!3d44.8415528!4d-0.5696673";
    Mock::given(path("/AbCd123"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", target))
        .mount(&server)
        .await;
    Mock::given(path("/missing")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    let resolved =
        links::resolve_short_link(&format!("{}/AbCd123", server.uri()), Duration::from_secs(5)).await.unwrap();
    assert_eq!(resolved, target);
    let place = links::parse(&resolved).unwrap();
    assert_eq!(place.position.map(|p| (p.lat, p.lon)), Some((44.8415528, -0.5696673)));
    let err =
        links::resolve_short_link(&format!("{}/missing", server.uri()), Duration::from_secs(5)).await.unwrap_err();
    assert!(err.contains("HTTP 404"), "{err}");
}
