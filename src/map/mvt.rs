// SPDX-License-Identifier: AGPL-3.0-only
//! Decoder for Mapbox Vector Tiles (MVT 2.1, protocol buffers), keeping only
//! the layers text maps draw.

use std::collections::HashMap;

/// A decoded vector tile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VectorTile {
    pub layers: HashMap<String, Layer>,
    size: usize,
}

impl VectorTile {
    pub fn layer(&self, name: &str) -> Option<&Layer> {
        self.layers.get(name)
    }

    /// Approximate memory use, for the tile cache budget.
    pub fn byte_size(&self) -> usize {
        self.size
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Size of the tile's coordinate space (usually 4096).
    pub extent: u32,
    pub features: Vec<Feature>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeomType {
    Point,
    Line,
    Polygon,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Number(f64),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    pub kind: GeomType,
    pub properties: Vec<(String, Value)>,
    /// Points, line parts or polygon rings, in tile coordinates.
    pub parts: Vec<Vec<(i32, i32)>>,
}

impl Feature {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.properties.iter().find(|(k, _)| k == key).and_then(|(_, v)| match v {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        })
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.properties.iter().find(|(k, _)| k == key).and_then(|(_, v)| match v {
            Value::Number(n) => Some(*n),
            _ => None,
        })
    }

    /// Whether a property is set: `true`, a number other than zero, or the
    /// words `true` or `yes`.
    pub fn flag(&self, key: &str) -> bool {
        self.properties.iter().find(|(k, _)| k == key).is_some_and(|(_, v)| match v {
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0,
            Value::String(s) => matches!(s.as_str(), "true" | "yes"),
        })
    }
}

/// Minimal protocol buffer reader.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn done(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *self.buf.get(self.pos).ok_or("truncated varint")?;
            self.pos += 1;
            value |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("varint too long".into())
    }

    fn key(&mut self) -> Result<(u64, u8), String> {
        let key = self.varint()?;
        Ok((key >> 3, (key & 7) as u8))
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(len).filter(|e| *e <= self.buf.len()).ok_or("truncated field")?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let len = self.varint()? as usize;
        self.take(len)
    }

    fn skip(&mut self, wire: u8) -> Result<(), String> {
        match wire {
            0 => self.varint().map(|_| ()),
            1 => self.take(8).map(|_| ()),
            2 => self.bytes().map(|_| ()),
            5 => self.take(4).map(|_| ()),
            other => Err(format!("unsupported wire type {other}")),
        }
    }

    fn packed(&mut self) -> Result<Vec<u32>, String> {
        let mut inner = Reader::new(self.bytes()?);
        let mut out = Vec::new();
        while !inner.done() {
            out.push(inner.varint()? as u32);
        }
        Ok(out)
    }
}

fn zigzag(n: u32) -> i32 {
    ((n >> 1) as i32) ^ -((n & 1) as i32)
}

fn decode_value(bytes: &[u8]) -> Result<Value, String> {
    let mut r = Reader::new(bytes);
    let mut value = Value::Bool(false);
    while !r.done() {
        let (field, wire) = r.key()?;
        value = match (field, wire) {
            (1, 2) => Value::String(String::from_utf8_lossy(r.bytes()?).into_owned()),
            (2, 5) => Value::Number(f32::from_le_bytes(r.take(4)?.try_into().expect("4 bytes")) as f64),
            (3, 1) => Value::Number(f64::from_le_bytes(r.take(8)?.try_into().expect("8 bytes"))),
            (4, 0) | (5, 0) => Value::Number(r.varint()? as i64 as f64),
            (6, 0) => {
                let n = r.varint()?;
                Value::Number(((n >> 1) as i64 ^ -((n & 1) as i64)) as f64)
            }
            (7, 0) => Value::Bool(r.varint()? != 0),
            (_, wire) => {
                r.skip(wire)?;
                continue;
            }
        };
    }
    Ok(value)
}

fn decode_geometry(commands: &[u32]) -> Vec<Vec<(i32, i32)>> {
    let mut parts: Vec<Vec<(i32, i32)>> = Vec::new();
    let (mut x, mut y) = (0i32, 0i32);
    let mut i = 0;
    while i < commands.len() {
        let (id, count) = (commands[i] & 7, (commands[i] >> 3) as usize);
        i += 1;
        match id {
            1 | 2 => {
                for _ in 0..count {
                    let (Some(&dx), Some(&dy)) = (commands.get(i), commands.get(i + 1)) else { return parts };
                    i += 2;
                    x = x.wrapping_add(zigzag(dx));
                    y = y.wrapping_add(zigzag(dy));
                    if id == 1 || parts.is_empty() {
                        parts.push(vec![(x, y)]);
                    } else if let Some(part) = parts.last_mut() {
                        part.push((x, y));
                    }
                }
            }
            7 => {
                if let Some(part) = parts.last_mut()
                    && let Some(&first) = part.first()
                {
                    part.push(first);
                }
            }
            _ => return parts,
        }
    }
    parts
}

fn decode_layer(bytes: &[u8], keep: &[&str]) -> Result<Option<(String, Layer)>, String> {
    let mut r = Reader::new(bytes);
    let mut name = String::new();
    let mut extent = 4096;
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut raw_features = Vec::new();
    while !r.done() {
        let (field, wire) = r.key()?;
        match (field, wire) {
            (1, 2) => {
                name = String::from_utf8_lossy(r.bytes()?).into_owned();
                if !keep.contains(&name.as_str()) {
                    return Ok(None);
                }
            }
            (2, 2) => raw_features.push(r.bytes()?),
            (3, 2) => keys.push(String::from_utf8_lossy(r.bytes()?).into_owned()),
            (4, 2) => values.push(decode_value(r.bytes()?)?),
            (5, 0) => extent = r.varint()? as u32,
            (_, wire) => r.skip(wire)?,
        }
    }
    let mut features = Vec::with_capacity(raw_features.len());
    for raw in raw_features {
        let mut f = Reader::new(raw);
        let (mut tags, mut kind, mut geometry) = (Vec::new(), GeomType::Unknown, Vec::new());
        while !f.done() {
            let (field, wire) = f.key()?;
            match (field, wire) {
                (2, 2) => tags = f.packed()?,
                (3, 0) => {
                    kind = match f.varint()? {
                        1 => GeomType::Point,
                        2 => GeomType::Line,
                        3 => GeomType::Polygon,
                        _ => GeomType::Unknown,
                    }
                }
                (4, 2) => geometry = f.packed()?,
                (_, wire) => f.skip(wire)?,
            }
        }
        let properties = tags
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|kv| Some((keys.get(kv[0] as usize)?.clone(), values.get(kv[1] as usize)?.clone())))
            .collect();
        features.push(Feature { kind, properties, parts: decode_geometry(&geometry) });
    }
    Ok(Some((name, Layer { extent: extent.max(1), features })))
}

/// Decodes a tile, keeping only the layers named in `keep`. An empty input is
/// an empty tile.
pub fn decode(bytes: &[u8], keep: &[&str]) -> Result<VectorTile, String> {
    let mut r = Reader::new(bytes);
    let mut tile = VectorTile { layers: HashMap::new(), size: bytes.len() * 3 };
    while !r.done() {
        let (field, wire) = r.key()?;
        if (field, wire) == (3, 2) {
            if let Some((name, layer)) = decode_layer(r.bytes()?, keep)? {
                tile.layers.insert(name, layer);
            }
        } else {
            r.skip(wire)?;
        }
    }
    Ok(tile)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // A tiny protocol buffer writer to build test tiles.
    pub(crate) fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    pub(crate) fn field_bytes(field: u64, bytes: &[u8], out: &mut Vec<u8>) {
        varint(field << 3 | 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    pub(crate) fn packed(field: u64, values: &[u32], out: &mut Vec<u8>) {
        let mut inner = Vec::new();
        for v in values {
            varint(*v as u64, &mut inner);
        }
        field_bytes(field, &inner, out);
    }

    pub(crate) fn zz(n: i32) -> u32 {
        ((n << 1) ^ (n >> 31)) as u32
    }

    /// A feature with string properties (keys/values are indices).
    pub(crate) fn feature(kind: u64, tags: &[u32], geometry: &[u32]) -> Vec<u8> {
        let mut f = Vec::new();
        packed(2, tags, &mut f);
        varint(3 << 3, &mut f);
        varint(kind, &mut f);
        packed(4, geometry, &mut f);
        f
    }

    pub(crate) fn layer(name: &str, keys: &[&str], values: &[&str], features: &[Vec<u8>]) -> Vec<u8> {
        let mut l = Vec::new();
        varint(15 << 3, &mut l);
        varint(2, &mut l);
        field_bytes(1, name.as_bytes(), &mut l);
        for f in features {
            field_bytes(2, f, &mut l);
        }
        for k in keys {
            field_bytes(3, k.as_bytes(), &mut l);
        }
        for v in values {
            // "#n" encodes the number n, anything else a string.
            let mut value = Vec::new();
            match v.strip_prefix('#').and_then(|n| n.parse::<u64>().ok()) {
                Some(n) => {
                    varint(5 << 3, &mut value);
                    varint(n, &mut value);
                }
                None => field_bytes(1, v.as_bytes(), &mut value),
            }
            field_bytes(4, &value, &mut l);
        }
        varint(5 << 3, &mut l);
        varint(4096, &mut l);
        l
    }

    pub(crate) fn tile(layers: &[Vec<u8>]) -> Vec<u8> {
        let mut t = Vec::new();
        for l in layers {
            field_bytes(3, l, &mut t);
        }
        t
    }

    #[test]
    fn decodes_points_lines_and_polygons() {
        // A point at (10, 20), a line (0,0)->(100,0)->(100,50), a square ring.
        let point = feature(1, &[0, 0], &[9, zz(10), zz(20)]);
        let line = feature(2, &[0, 1, 1, 2], &[9, 0, 0, 18, zz(100), 0, 0, zz(50)]);
        let square = feature(3, &[], &[9, zz(1), zz(1), 26, zz(9), 0, 0, zz(9), zz(-9), 0, 15]);
        let data = tile(&[
            layer("road", &["name", "class"], &["Rue A", "street", "primary"], &[point, line, square]),
            layer("ignored", &[], &[], &[]),
        ]);
        let t = decode(&data, &["road"]).unwrap();
        assert!(t.layer("ignored").is_none());
        let road = t.layer("road").unwrap();
        assert_eq!(road.extent, 4096);
        assert_eq!(road.features[0].kind, GeomType::Point);
        assert_eq!(road.features[0].parts, vec![vec![(10, 20)]]);
        assert_eq!(road.features[0].str("name"), Some("Rue A"));
        assert_eq!(road.features[1].parts, vec![vec![(0, 0), (100, 0), (100, 50)]]);
        assert_eq!(road.features[1].str("class"), Some("primary"));
        assert_eq!(road.features[2].kind, GeomType::Polygon);
        assert_eq!(road.features[2].parts, vec![vec![(1, 1), (10, 1), (10, 10), (1, 10), (1, 1)]]);
    }

    #[test]
    fn numbers_and_errors() {
        let mut v = Vec::new();
        varint(5 << 3, &mut v);
        varint(7, &mut v);
        assert_eq!(decode_value(&v).unwrap(), Value::Number(7.0));
        let mut s = Vec::new();
        varint(6 << 3, &mut s);
        varint(zz(-3) as u64, &mut s);
        assert_eq!(decode_value(&s).unwrap(), Value::Number(-3.0));
        assert_eq!(decode(&[], &["road"]).unwrap().layers.len(), 0);
        assert!(decode(&[0x1a, 0xff], &["road"]).is_err(), "truncated layer");
        assert_eq!(zigzag(zz(-12345)), -12345);
    }
}
