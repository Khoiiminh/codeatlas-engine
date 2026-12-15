//! The shared GraphReader port behaviour. QueryGraph orchestration belongs to LOC-02.
use codeatlas_application::{RunContext, storage::*};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) fn query(
    snapshot: &Snapshot,
    query: &GraphQuery,
    run: &RunContext<'_>,
) -> Result<GraphQueryResult, StorageError> {
    check_cancel(run)?;
    if snapshot.info.status != "complete" {
        return Err(StorageError::SnapshotNotComplete);
    }
    let start = query.node_id.as_deref().unwrap_or("");
    if query.kind != "find_symbols" && !snapshot.nodes.iter().any(|n| n.id == start) {
        return Err(StorageError::NodeNotFound);
    }
    let limit = query.limit.unwrap_or(200) as usize;
    let depth = query.depth.unwrap_or(1);
    if !(1..=1000).contains(&limit) || !(1..=5).contains(&depth) {
        return Err(StorageError::Invalid("query bounds".into()));
    }
    if query.kind == "find_symbols" {
        let text = codeatlas_core::text::case_fold(
            query
                .text
                .as_ref()
                .ok_or_else(|| StorageError::Invalid("symbol text required".into()))?,
        );
        let mut nodes = Vec::new();
        for node in &snapshot.nodes {
            check_cancel(run)?;
            if !matches!(node.kind.as_str(), "file" | "external_module")
                && codeatlas_core::text::case_fold(&node.name).contains(&text)
            {
                nodes.push(node.clone());
            }
        }
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let truncated = nodes.len() > limit;
        nodes.truncate(limit);
        check_cancel(run)?;
        return Ok(GraphQueryResult {
            nodes,
            edges: vec![],
            truncated,
        });
    }
    let (outgoing, incoming, kind) = match query.kind.as_str() {
        "callers" => (false, true, Some("calls")),
        "callees" => (true, false, Some("calls")),
        "dependencies" => (true, false, Some("imports")),
        "dependents" => (false, true, Some("imports")),
        "neighbors" => (true, true, None),
        _ => return Err(StorageError::Invalid("query kind".into())),
    };
    let mut adjacency: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, edge) in snapshot.edges.iter().enumerate() {
        check_cancel(run)?;
        if kind.is_some_and(|k| edge.kind != k)
            || (kind.is_none()
                && query
                    .edge_kinds
                    .as_ref()
                    .is_some_and(|k| !k.contains(&edge.kind)))
        {
            continue;
        }
        if outgoing {
            adjacency.entry(&edge.source).or_default().push(i);
        }
        if incoming && let Some(target) = &edge.target {
            adjacency.entry(target).or_default().push(i);
        }
    }
    let mut queue = VecDeque::from([(start, 0_u8)]);
    let mut seen = BTreeSet::from([start]);
    let mut reached = BTreeSet::new();
    let mut edges = BTreeSet::new();
    while let Some((node, distance)) = queue.pop_front() {
        check_cancel(run)?;
        if distance >= depth {
            continue;
        }
        for &i in adjacency.get(node).into_iter().flatten() {
            check_cancel(run)?;
            edges.insert(i);
            let edge = &snapshot.edges[i];
            let far = if edge.source == node && outgoing {
                edge.target.as_deref()
            } else {
                Some(edge.source.as_str())
            };
            if let Some(far) = far {
                if far != start {
                    reached.insert(far);
                }
                if seen.insert(far) {
                    queue.push_back((far, distance + 1));
                }
            }
        }
    }
    let truncated = reached.len() > limit;
    let kept: BTreeSet<_> = reached.into_iter().take(limit).collect();
    let mut nodes: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|n| kept.contains(n.id.as_str()))
        .cloned()
        .collect();
    let mut edges: Vec<_> = edges
        .into_iter()
        .map(|i| &snapshot.edges[i])
        .filter(|e| {
            (e.source == start || kept.contains(e.source.as_str()))
                && e.target
                    .as_deref()
                    .is_none_or(|t| t == start || kept.contains(t))
        })
        .cloned()
        .collect();
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    edges.sort_by(|a, b| a.id.cmp(&b.id));
    check_cancel(run)?;
    Ok(GraphQueryResult {
        nodes,
        edges,
        truncated,
    })
}
