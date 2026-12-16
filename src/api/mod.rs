// SPDX-License-Identifier: AGPL-3.0-only
//! Clients for the web services: the map services (Mapbox, HERE, TomTom,
//! Esri), the routing service that needs no key and Transitous.

pub mod directions;
pub mod elevation;
pub mod esri;
pub mod geocoding;
pub mod here;
pub mod key;
pub mod mapbox;
pub mod nearby;
pub mod search;
mod service;
pub mod tilequery;
pub mod tomtom;
pub mod transitous;
pub mod valhalla;

pub use service::{Access, MapService, Notices, ServiceKind, TileEndpoint, TileRequest};
