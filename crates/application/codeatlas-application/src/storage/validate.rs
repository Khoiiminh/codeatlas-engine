//! Validate stored records without I/O; use the existing domain graph invariants.
use super::*;
use crate::{Edge, EdgeTarget, FileNode, Graph, Node, Site};
use codeatlas_core::{
    AnalyzerName, ContentHash, Declaration, DeclaredSymbol, DiagnosticCode, Evidence, EvidenceKind,
    Language, Position as CorePosition, Range as CoreRange, RelationKind, RepoPath, SourceLocation,
    SymbolKind, UnresolvedReason, build_symbols,
};
use std::collections::{BTreeMap, BTreeSet};

fn invalid(message: &str) -> StorageError {
    StorageError::Invalid(message.into())
}
fn hash(value: &str) -> Result<ContentHash, StorageError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid("expected lower-case SHA-256"));
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).map_err(|_| invalid("hash"))?;
    }
    Ok(ContentHash::from_bytes(bytes))
}
impl Location {
    pub fn to_core(&self) -> Result<SourceLocation, StorageError> {
        let position = |p: &Position| CorePosition::new(p.line, p.character);
        Ok(SourceLocation {
            path: RepoPath::new(self.path.clone())
                .map_err(|_| invalid("repository-relative location"))?,
            range: CoreRange::new(position(&self.range.start), position(&self.range.end))
                .map_err(|_| invalid("reversed source range"))?,
        })
    }
}
pub fn relation(value: &str) -> Result<RelationKind, StorageError> {
    RelationKind::ALL
        .into_iter()
        .find(|k| k.as_str() == value)
        .ok_or_else(|| invalid("edge kind"))
}
impl Snapshot {
    /// Validate without changing the persisted representation, including legacy edge ids.
    pub fn validate(&self, run: &RunContext<'_>) -> Result<(), StorageError> {
        check_cancel(run)?;
        if self.info.status == "in_progress" {
            return Err(StorageError::InvalidStatus);
        }
        if !matches!(self.info.status.as_str(), "complete" | "failed") {
            return Err(invalid("snapshot status"));
        }
        for value in [
            &self.info.snapshot_id,
            &self.info.repository.name,
            &self.info.engine_version,
            &self.info.contract_version,
        ] {
            if value.is_empty() {
                return Err(invalid("empty snapshot identity/version"));
            }
        }
        hash(&self.info.source.content_fingerprint)?;
        hash(&self.info.config_fingerprint)?;
        let created = timestamp(&self.info.created_at)?;
        if let Some(completed) = &self.info.completed_at
            && timestamp(completed)? < created
        {
            return Err(invalid("completion precedes creation"));
        }
        let mut nodes = Vec::new();
        let mut ids = BTreeMap::new();
        for n in &self.nodes {
            check_cancel(run)?;
            if n.id.is_empty() || n.id.chars().count() > 512 || ids.contains_key(&n.id) {
                return Err(invalid("duplicate/invalid node id"));
            }
            let node = match n.kind.as_str() {
                "external_module" => {
                    if let Some(loc) = &n.location {
                        loc.to_core()?;
                    }
                    if !codeatlas_core::semantic::valid_module_specifier(&n.name) {
                        return Err(invalid("empty external specifier"));
                    }
                    Node::external(n.name.clone())
                }
                "file" => {
                    if n.name.is_empty() {
                        return Err(invalid("empty file name"));
                    }
                    let loc = n
                        .location
                        .as_ref()
                        .ok_or_else(|| invalid("file location"))?
                        .to_core()?;
                    if loc.range.start() != CorePosition::new(0, 0) {
                        return Err(invalid("whole-file location must start at zero"));
                    }
                    let lang = match n.language.as_deref() {
                        Some("typescript") => Language::TypeScript,
                        Some("javascript") => Language::JavaScript,
                        Some("tsx") => Language::Tsx,
                        Some("jsx") => Language::Jsx,
                        _ => return Err(invalid("file language")),
                    };
                    Node::file(FileNode {
                        path: loc.path,
                        language: lang,
                        size_bytes: 0,
                        content_hash: hash(
                            n.content_hash
                                .as_deref()
                                .ok_or_else(|| invalid("file hash"))?,
                        )?,
                        end: Some(loc.range.end()),
                    })
                }
                kind => {
                    let kind = SymbolKind::ALL
                        .into_iter()
                        .find(|k| k.as_str() == kind)
                        .ok_or_else(|| invalid("symbol kind"))?;
                    let loc = n
                        .location
                        .as_ref()
                        .ok_or_else(|| invalid("symbol location"))?
                        .to_core()?;
                    let qualified = n.qualified_name.as_deref().unwrap_or(&n.name);
                    if qualified.is_empty() || n.name.is_empty() {
                        return Err(invalid("empty symbol name"));
                    }
                    // Split only the actual parent prefix: a quoted/computed name may itself contain dots.
                    let prefix = qualified
                        .strip_suffix(&n.name)
                        .and_then(|p| p.strip_suffix('.'));
                    let segments = match prefix {
                        Some(parent) if !parent.is_empty() => vec![parent.into(), n.name.clone()],
                        _ => vec![qualified.into()],
                    };
                    let symbol = build_symbols(
                        &loc.path,
                        vec![DeclaredSymbol {
                            qualified_name: segments,
                            declaration: Declaration {
                                range: loc.range,
                                name_range: loc.range,
                                kind,
                            },
                            exported: n.exported.unwrap_or(false),
                        }],
                        &BTreeSet::new(),
                    )
                    .pop()
                    .ok_or_else(|| invalid("symbol"))?;
                    if symbol.name() != n.name {
                        return Err(invalid("symbol short name differs from its identity"));
                    }
                    if n.exported
                        .is_some_and(|exported| exported != symbol.exported())
                    {
                        return Err(invalid("symbol export flag differs from its identity"));
                    }
                    Node::symbol(symbol)
                }
            };
            if node.id().as_str() != n.id {
                return Err(invalid("node id differs from its identity"));
            }
            ids.insert(n.id.clone(), node.id().clone());
            nodes.push(node);
        }
        let mut edges = Vec::new();
        let mut edge_ids = BTreeSet::new();
        for e in &self.edges {
            check_cancel(run)?;
            if e.id.is_empty() || e.id.chars().count() > 512 || !edge_ids.insert(&e.id) {
                return Err(invalid("duplicate/invalid edge id"));
            }
            let source = ids
                .get(&e.source)
                .ok_or_else(|| invalid("edge source missing"))?
                .clone();
            let target = match (e.resolution.as_str(), &e.target, &e.unresolved) {
                ("resolved", Some(t), None) => EdgeTarget::Node(
                    ids.get(t)
                        .ok_or_else(|| invalid("edge target missing"))?
                        .clone(),
                ),
                ("unresolved", None, Some(u)) => EdgeTarget::Unresolved {
                    specifier: u.specifier.clone(),
                    reason: match u.reason.as_str() {
                        "not_found" => UnresolvedReason::NotFound,
                        "ambiguous" => UnresolvedReason::Ambiguous,
                        "dynamic" => UnresolvedReason::Dynamic,
                        "unsupported" => UnresolvedReason::Unsupported,
                        _ => return Err(invalid("unresolved reason")),
                    },
                },
                _ => return Err(invalid("inconsistent edge resolution")),
            };
            let mut sites = Vec::new();
            for ev in &e.evidence {
                check_cancel(run)?;
                let kind = match ev.kind.as_str() {
                    "semantic" => EvidenceKind::Semantic,
                    "syntactic" => EvidenceKind::Syntactic,
                    "inferred" => EvidenceKind::Inferred,
                    _ => return Err(invalid("evidence kind")),
                };
                let analyzer =
                    AnalyzerName::new(&ev.analyzer).map_err(|_| invalid("analyzer name"))?;
                sites.push(Site {
                    location: ev.location.to_core()?,
                    type_only: false,
                    evidence: vec![Evidence::new(kind, &analyzer)],
                });
            }
            edges.push(Edge::new(relation(&e.kind)?, source, target, sites));
        }
        Graph::from_parts(nodes, edges)
            .map_err(|v| invalid(&format!("graph invariants: {v:?}")))?;
        for d in &self.diagnostics {
            check_cancel(run)?;
            if DiagnosticCode::new(&d.code).is_none()
                || !matches!(d.severity.as_str(), "error" | "warning" | "info")
                || d.message.is_empty()
            {
                return Err(invalid("diagnostic"));
            }
            if let Some(loc) = &d.location {
                loc.to_core()?;
            }
        }
        let stats = Stats {
            files: self.nodes.iter().filter(|n| n.kind == "file").count() as u64,
            nodes: self.nodes.len() as u64,
            edges: self.edges.len() as u64,
            unresolved_edges: self
                .edges
                .iter()
                .filter(|e| e.resolution == "unresolved")
                .count() as u64,
            diagnostics: self.diagnostics.len() as u64,
        };
        if stats != self.info.stats {
            return Err(invalid("snapshot statistics differ from content"));
        }
        check_cancel(run)
    }
}

/// UTC second anchor, leap-second flag and normalized fraction, in instant order.
/// A leap second uses the preceding :59 anchor, so it cannot equal the next midnight.
pub fn timestamp(s: &str) -> Result<(i64, bool, String), StorageError> {
    let bad = || invalid("invalid RFC3339 timestamp");
    let b = s.as_bytes();
    if !s.is_ascii()
        || b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return Err(bad());
    }
    let num = |a: usize, z: usize| {
        let part = s.get(a..z).ok_or_else(bad)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return Err(bad());
        }
        part.parse::<i64>().map_err(|_| bad())
    };
    let (year, month, day, hour, minute, second) = (
        num(0, 4)?,
        num(5, 7)?,
        num(8, 10)?,
        num(11, 13)?,
        num(14, 16)?,
        num(17, 19)?,
    );
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 60 {
        return Err(bad());
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day < 1 || day > days[(month - 1) as usize] {
        return Err(bad());
    }
    let mut index = 19;
    let mut fraction = String::new();
    if b.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while b.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        let count = index - start;
        if count == 0 {
            return Err(bad());
        }
        fraction = s[start..index].trim_end_matches('0').into();
    }
    let offset = match b.get(index) {
        Some(b'Z' | b'z') if index + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if index + 6 == b.len() && b[index + 3] == b':' => {
            let h = num(index + 1, index + 3)?;
            let m = num(index + 4, index + 6)?;
            if h > 23 || m > 59 {
                return Err(bad());
            }
            (h * 60 + m) * 60 * if *sign == b'+' { 1 } else { -1 }
        }
        _ => return Err(bad()),
    };
    // Gregorian civil date, using March as the first month (400-year eras).
    let civil_day = |year: i64, month: i64, day: i64| {
        let y = year - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let yo = y - era * 400;
        let m = month + if month > 2 { -3 } else { 9 };
        let doy = (153 * m + 2) / 5 + day - 1;
        era * 146097 + yo * 365 + yo / 4 - yo / 100 + doy
    };
    let anchor =
        civil_day(year, month, day) * 86400 + hour * 3600 + minute * 60 + second.min(59) - offset;
    if second == 60 {
        let next_day = anchor.div_euclid(86400) + 1;
        // RFC3339 places positive leap seconds at the end of a UTC month. Offsets
        // can put the written date in the following local month or year.
        let month_end =
            (year - 1..=year + 1).any(|y| (1..=12).any(|m| civil_day(y, m, 1) == next_day));
        if anchor.rem_euclid(86400) != 86399 || !month_end {
            return Err(bad());
        }
    }
    Ok((anchor, second == 60, fraction))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn positive_leap_seconds_have_their_own_instant_and_accept_offsets() {
        let before = timestamp("2016-12-31T23:59:59.999999Z").unwrap();
        let leap = timestamp("2016-12-31T23:59:60Z").unwrap();
        let fractional_leap = timestamp("2016-12-31T23:59:60.5Z").unwrap();
        let midnight = timestamp("2017-01-01T00:00:00Z").unwrap();
        assert!(before < leap && leap < fractional_leap && fractional_leap < midnight);
        assert_eq!(leap, timestamp("2017-01-01T06:59:60+07:00").unwrap());
        assert_eq!(leap, timestamp("2016-12-31T18:59:60-05:00").unwrap());
        for bad in [
            "2016-12-31T23:59:61Z",
            "2016-12-31T22:59:60Z",
            "2016-12-30T23:59:60Z",
        ] {
            assert!(timestamp(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn timestamps_compare_instants_and_reject_invalid_dates() {
        assert_eq!(
            timestamp("2026-12-12T10:00:00Z"),
            timestamp("2026-12-12T17:00:00+07:00")
        );
        assert!(
            timestamp("2026-12-12T10:00:00.000000001Z").unwrap()
                > timestamp("2026-12-12T10:00:00Z").unwrap()
        );
        for bad in [
            "2026-02-29T00:00:00Z",
            "2026-12-12T24:00:00Z",
            "2026-12-12T10:00:00+24:00",
            "2026-12-12T10:00:00.Z",
            "é",
        ] {
            assert!(timestamp(bad).is_err(), "{bad}");
        }
        assert!(timestamp("2024-02-29T00:00:00Z").is_ok());
    }
    #[test]
    fn timestamp_precision_is_not_limited_and_numeric_fields_have_no_signs() {
        assert_eq!(
            timestamp("2026-12-12T10:00:00.123456789100Z").unwrap(),
            timestamp("2026-12-12T10:00:00.1234567891Z").unwrap()
        );
        assert!(
            timestamp("2026-12-12T10:00:00.1234567892Z").unwrap()
                > timestamp("2026-12-12T10:00:00.1234567891Z").unwrap()
        );
        for bad in [
            "-001-12-12T10:00:00Z",
            "2026-12-12T-1:00:00Z",
            "2026-12-12T10:00:00+-1:00",
        ] {
            assert!(timestamp(bad).is_err(), "{bad}");
        }
    }
}
