// SPDX-License-Identifier: AGPL-3.0-only
//! TomTom's types of points of interest (the ids the Places Search API
//! filters by), from its documentation. TomTom has no request that lists
//! them and publishes no names for them: the names shown are the ids in
//! plain words.

use crate::api::search::Category;
use std::sync::OnceLock;

/// One type per line: id, tab, the group it belongs to.
const TABLE: &str = include_str!("categories.tsv");

/// `railway_station` → `Railway station`.
fn name_of(id: &str) -> String {
    let words = id.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => words,
    }
}

fn table() -> &'static [Category] {
    static LIST: OnceLock<Vec<Category>> = OnceLock::new();
    LIST.get_or_init(|| {
        TABLE
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(id, _group)| Category { id: id.to_owned(), name: name_of(id) })
            .collect()
    })
}

/// All types, sorted by name.
pub fn all() -> Vec<Category> {
    let mut list: Vec<Category> = table().to_vec();
    list.sort_by_key(|c| c.name.to_lowercase());
    list
}

/// The type with this id, or with this name.
pub fn find(text: &str) -> Option<Category> {
    let plain = |s: &str| s.trim().to_lowercase().replace([' ', '-'], "_");
    let wanted = plain(text);
    table().iter().find(|c| plain(&c.id) == wanted).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_finds_types() {
        assert!(table().len() > 600);
        assert!(table().iter().all(|c| !c.id.is_empty()
            && c.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')));
        assert_eq!(find("Drop-off point").map(|c| c.id), Some("drop-off_point".to_owned()));
        assert_eq!(name_of("public_transport_stop"), "Public transport stop");
        assert_eq!(find("pharmacy").map(|c| c.name), Some("Pharmacy".to_owned()));
        assert_eq!(find("Railway Station").map(|c| c.id), Some("railway_station".to_owned()));
        assert_eq!(find("no such kind of place"), None);
        let list = all();
        assert!(list.windows(2).all(|w| w[0].name.to_lowercase() <= w[1].name.to_lowercase()));
    }
}
