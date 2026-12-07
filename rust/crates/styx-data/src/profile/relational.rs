//! Relational/graph profiler: directed degree distributions, pair multiplicity,
//! reciprocity, self-loop rate, exact weakly connected components (WCC), and
//! optional flag-gated sampled local clustering (`docs/PROFILE_SPEC.md` Section 7).

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use arrow_array::{ArrayRef, RecordBatch, StringArray, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::engine::DEFAULT_BATCH_SIZE;
use crate::error::AdapterError;
use crate::profile::account::AccountAccum;
use crate::profile::numeric::{NeumaierSum, norm_zero};

/// Arrow schema for `degree_distributions.parquet` (`docs/PROFILE_SPEC.md` 7).
#[must_use]
pub fn degree_distributions_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("kind", DataType::Utf8, false),
        Field::new("degree", DataType::UInt64, false),
        Field::new("account_count", DataType::UInt64, false),
    ]))
}

/// Arrow schema for `pair_multiplicity.parquet` (`docs/PROFILE_SPEC.md` 7).
#[must_use]
pub fn pair_multiplicity_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("multiplicity", DataType::UInt64, false),
        Field::new("pair_count", DataType::UInt64, false),
    ]))
}

/// Arrow schema for `wcc_sizes.parquet` (`docs/PROFILE_SPEC.md` 7).
#[must_use]
pub fn wcc_sizes_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("component_size", DataType::UInt64, false),
        Field::new("component_count", DataType::UInt64, false),
    ]))
}

/// Optional seeded-sample local clustering statistics (`compute_clustering = true`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusteringStats {
    /// Deterministic seed used to select sampled nodes.
    pub subsampling_seed: u64,
    /// Number of undirected simple-graph nodes with degree `>= 2`.
    pub eligible_nodes: u64,
    /// Actual number of nodes evaluated (`min(sample_size, eligible_nodes)`).
    pub sampled_nodes: u64,
    /// Mean local clustering coefficient over sampled eligible nodes.
    pub mean_local_clustering: Option<f64>,
}

/// Complete relational/graph section of `normal/profile.json` (`docs/PROFILE_SPEC.md` 7).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RelationalProfile {
    /// Active normal account node count `|V|`.
    pub node_count: u64,
    /// Normal transaction multiset edge count `|E|`.
    pub edge_multiset_count: u64,
    /// Distinct directed `(source_account, destination_account)` pairs `|E_unique|`.
    pub unique_directed_pairs: u64,
    /// Repeated-counterparty rate `1 - |E_unique| / |E|`.
    pub repeated_counterparty_rate: f64,
    /// Number of normal transactions with `source_account == destination_account`.
    pub self_loop_count: u64,
    /// Self-loop fraction `self_loop_count / |E|`.
    pub self_loop_rate: f64,
    /// Count of distinct non-self directed edges `(u, v)` with `u != v`.
    pub non_self_unique_edges: u64,
    /// Count of distinct non-self edges `(u, v)` where `(v, u)` also exists.
    pub reciprocal_unique_edges: u64,
    /// Edge-level reciprocity `reciprocal_unique_edges / non_self_unique_edges`.
    pub edge_reciprocity: Option<f64>,
    /// Total non-self transactions.
    pub non_self_tx_count: u64,
    /// Non-self transactions occurring on reciprocal edges.
    pub reciprocal_tx_count: u64,
    /// Volume-weighted reciprocity `reciprocal_tx_count / non_self_tx_count`.
    pub volume_reciprocity: Option<f64>,
    /// Total number of weakly connected components.
    pub wcc_count: u64,
    /// Node count of the largest weakly connected component.
    pub giant_component_size: u64,
    /// Fraction of nodes in the giant weakly connected component.
    pub giant_component_fraction: f64,
    /// Optional sampled local clustering stats (`None` unless `compute_clustering = true`).
    pub clustering: Option<ClusteringStats>,
}

/// Output of the relational pass, returning per-vertex unique counterparty degrees for `account_summary.parquet`.
pub(crate) struct RelationalOutput {
    pub(crate) profile: RelationalProfile,
    pub(crate) distinct_out: Vec<u64>,
    pub(crate) distinct_in: Vec<u64>,
}

/// Disjoint Set Union (union by size + path halving) for exact WCC over dense indices `0..V`.
struct DisjointSet {
    parent: Vec<u32>,
    size: Vec<u32>,
}

impl DisjointSet {
    fn new(n: usize) -> Self {
        let parent = (0..n)
            .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
            .collect();
        let size = vec![1_u32; n];
        Self { parent, size }
    }

    fn find(&mut self, mut x: u32) -> u32 {
        while let Some(&p) = self.parent.get(usize::try_from(x).unwrap_or(usize::MAX)) {
            if p == x {
                break;
            }
            let gp = self
                .parent
                .get(usize::try_from(p).unwrap_or(usize::MAX))
                .copied()
                .unwrap_or(p);
            if let Some(slot) = self
                .parent
                .get_mut(usize::try_from(x).unwrap_or(usize::MAX))
            {
                *slot = gp;
            }
            x = gp;
        }
        x
    }

    fn union(&mut self, a: u32, b: u32) {
        let mut ra = self.find(a);
        let mut rb = self.find(b);
        if ra == rb {
            return;
        }
        let sa = self
            .size
            .get(usize::try_from(ra).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or(1);
        let sb = self
            .size
            .get(usize::try_from(rb).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or(1);
        if sa < sb {
            std::mem::swap(&mut ra, &mut rb);
        }
        if let Some(p_rb) = self
            .parent
            .get_mut(usize::try_from(rb).unwrap_or(usize::MAX))
        {
            *p_rb = ra;
        }
        if let Some(s_ra) = self.size.get_mut(usize::try_from(ra).unwrap_or(usize::MAX)) {
            *s_ra = sa.saturating_add(sb);
        }
    }
}

/// Computes all relational metrics and writes `degree_distributions.parquet`,
/// `pair_multiplicity.parquet`, and `wcc_sizes.parquet`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_relational_profile(
    accounts: &[AccountAccum],
    mut edges: Vec<(u32, u32)>,
    compute_clustering: bool,
    clustering_sample_size: usize,
    compute_communities: bool,
    subsampling_seed: u64,
    degree_parquet: &Path,
    multiplicity_parquet: &Path,
    wcc_parquet: &Path,
) -> Result<RelationalOutput, AdapterError> {
    if compute_communities {
        warn!(
            "compute_communities = true requested, but community detection is deferred past Milestone 1"
        );
    }

    let num_nodes = accounts.len();
    let edge_multiset_count = u64::try_from(edges.len()).unwrap_or(u64::MAX);
    let mut distinct_out = vec![0_u64; num_nodes];
    let mut distinct_in = vec![0_u64; num_nodes];
    let mut pair_mult_hist: BTreeMap<u64, u64> = BTreeMap::new();
    let mut dsu = DisjointSet::new(num_nodes);

    edges.sort_unstable();

    let mut unique_directed_pairs = 0_u64;
    let mut self_loop_count = 0_u64;
    let mut non_self_tx_count = 0_u64;
    let mut non_self_unique: Vec<(u32, u32, u64)> = Vec::new();

    let mut i = 0;
    while i < edges.len() {
        let (u, v) = edges[i];
        let mut mult = 1_u64;
        while i + usize::try_from(mult).unwrap_or(0) < edges.len()
            && edges[i + usize::try_from(mult).unwrap_or(0)] == (u, v)
        {
            mult += 1;
        }
        i += usize::try_from(mult).unwrap_or(1);

        unique_directed_pairs += 1;
        *pair_mult_hist.entry(mult).or_insert(0) += 1;

        if let Some(slot) = distinct_out.get_mut(usize::try_from(u).unwrap_or(usize::MAX)) {
            *slot += 1;
        }
        if let Some(slot) = distinct_in.get_mut(usize::try_from(v).unwrap_or(usize::MAX)) {
            *slot += 1;
        }

        if u == v {
            self_loop_count += mult;
        } else {
            non_self_tx_count += mult;
            non_self_unique.push((u, v, mult));
            dsu.union(u, v);
        }
    }
    drop(edges);

    // Reciprocity via binary search on sorted non_self_unique
    let non_self_unique_edges = u64::try_from(non_self_unique.len()).unwrap_or(u64::MAX);
    let mut reciprocal_unique_edges = 0_u64;
    let mut reciprocal_tx_count = 0_u64;
    for &(u, v, mult) in &non_self_unique {
        if non_self_unique
            .binary_search_by_key(&(v, u), |&(a, b, _)| (a, b))
            .is_ok()
        {
            reciprocal_unique_edges += 1;
            reciprocal_tx_count += mult;
        }
    }

    let edge_reciprocity = if non_self_unique_edges == 0 {
        None
    } else {
        Some(norm_zero(
            reciprocal_unique_edges as f64 / non_self_unique_edges as f64,
        ))
    };
    let volume_reciprocity = if non_self_tx_count == 0 {
        None
    } else {
        Some(norm_zero(
            reciprocal_tx_count as f64 / non_self_tx_count as f64,
        ))
    };

    // Optional seeded local clustering before dropping non_self_unique
    let clustering = if compute_clustering {
        Some(compute_sampled_local_clustering(
            num_nodes,
            &non_self_unique,
            clustering_sample_size,
            subsampling_seed,
        ))
    } else {
        None
    };
    drop(non_self_unique);

    // Exact WCC size distribution
    let mut wcc_hist: BTreeMap<u64, u64> = BTreeMap::new();
    let mut wcc_count = 0_u64;
    let mut giant_component_size = 0_u64;
    for idx in 0..num_nodes {
        let u = u32::try_from(idx).unwrap_or(u32::MAX);
        if dsu.find(u) == u {
            let sz = u64::from(dsu.size.get(idx).copied().unwrap_or(1));
            *wcc_hist.entry(sz).or_insert(0) += 1;
            wcc_count += 1;
            if sz > giant_component_size {
                giant_component_size = sz;
            }
        }
    }
    let node_count = u64::try_from(num_nodes).unwrap_or(u64::MAX);
    let giant_component_fraction = if node_count == 0 {
        0.0
    } else {
        norm_zero(giant_component_size as f64 / node_count as f64)
    };

    // 4 degree distributions: tx_in, tx_out, unique_in, unique_out (deterministic alphabetical order)
    let mut tx_in_hist: BTreeMap<u64, u64> = BTreeMap::new();
    let mut tx_out_hist: BTreeMap<u64, u64> = BTreeMap::new();
    let mut uniq_in_hist: BTreeMap<u64, u64> = BTreeMap::new();
    let mut uniq_out_hist: BTreeMap<u64, u64> = BTreeMap::new();

    for (idx, acc) in accounts.iter().enumerate() {
        *tx_in_hist.entry(acc.tx_in_count).or_insert(0) += 1;
        *tx_out_hist.entry(acc.tx_out_count).or_insert(0) += 1;
        *uniq_in_hist
            .entry(distinct_in.get(idx).copied().unwrap_or(0))
            .or_insert(0) += 1;
        *uniq_out_hist
            .entry(distinct_out.get(idx).copied().unwrap_or(0))
            .or_insert(0) += 1;
    }

    write_degree_parquet(
        &[
            ("tx_in", &tx_in_hist),
            ("tx_out", &tx_out_hist),
            ("unique_in", &uniq_in_hist),
            ("unique_out", &uniq_out_hist),
        ],
        degree_parquet,
    )?;
    write_two_u64_parquet(
        &pair_mult_hist,
        pair_multiplicity_arrow_schema(),
        multiplicity_parquet,
    )?;
    write_two_u64_parquet(&wcc_hist, wcc_sizes_arrow_schema(), wcc_parquet)?;

    let repeated_counterparty_rate = if edge_multiset_count == 0 {
        0.0
    } else {
        norm_zero(1.0 - (unique_directed_pairs as f64 / edge_multiset_count as f64))
    };
    let self_loop_rate = if edge_multiset_count == 0 {
        0.0
    } else {
        norm_zero(self_loop_count as f64 / edge_multiset_count as f64)
    };

    let profile = RelationalProfile {
        node_count,
        edge_multiset_count,
        unique_directed_pairs,
        repeated_counterparty_rate,
        self_loop_count,
        self_loop_rate,
        non_self_unique_edges,
        reciprocal_unique_edges,
        edge_reciprocity,
        non_self_tx_count,
        reciprocal_tx_count,
        volume_reciprocity,
        wcc_count,
        giant_component_size,
        giant_component_fraction,
        clustering,
    };

    Ok(RelationalOutput {
        profile,
        distinct_out,
        distinct_in,
    })
}

/// Deterministic sampled local clustering coefficient on undirected simple projection (`7`).
fn compute_sampled_local_clustering(
    num_nodes: usize,
    non_self_unique: &[(u32, u32, u64)],
    sample_size: usize,
    seed: u64,
) -> ClusteringStats {
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); num_nodes];
    for &(u, v, _) in non_self_unique {
        if let Some(nu) = adj.get_mut(usize::try_from(u).unwrap_or(usize::MAX)) {
            nu.push(v);
        }
        if let Some(nv) = adj.get_mut(usize::try_from(v).unwrap_or(usize::MAX)) {
            nv.push(u);
        }
    }
    for nbrs in &mut adj {
        nbrs.sort_unstable();
        nbrs.dedup();
    }

    let mut eligible: Vec<usize> = adj
        .iter()
        .enumerate()
        .filter_map(|(idx, nbrs)| (nbrs.len() >= 2).then_some(idx))
        .collect();
    let eligible_nodes = u64::try_from(eligible.len()).unwrap_or(u64::MAX);

    if eligible.is_empty() {
        return ClusteringStats {
            subsampling_seed: seed,
            eligible_nodes: 0,
            sampled_nodes: 0,
            mean_local_clustering: None,
        };
    }

    // Deterministic seeded Fisher-Yates prefix shuffle (SplitMix64)
    let k = sample_size.min(eligible.len());
    let mut rng_state = seed;
    for i in 0..k {
        rng_state = splitmix64(rng_state);
        let span = eligible.len() - i;
        let offset = usize::try_from(rng_state % (span as u64)).unwrap_or(0);
        eligible.swap(i, i + offset);
    }

    let mut local_coeffs = Vec::with_capacity(k);
    for &node in &eligible[..k] {
        let nbrs = &adj[node];
        let deg = nbrs.len();
        let mut triangles = 0_u64;
        for (idx_a, &a) in nbrs.iter().enumerate() {
            let nbrs_a = &adj[usize::try_from(a).unwrap_or(0)];
            triangles += count_sorted_intersection(&nbrs[(idx_a + 1)..], nbrs_a);
        }
        let denom = (deg as u64) * ((deg as u64) - 1) / 2;
        if denom > 0 {
            local_coeffs.push(triangles as f64 / denom as f64);
        }
    }

    local_coeffs.sort_by(f64::total_cmp);
    let mut sum = NeumaierSum::default();
    for &c in &local_coeffs {
        sum.add(c);
    }
    let mean_local_clustering = if local_coeffs.is_empty() {
        None
    } else {
        Some(norm_zero(sum.finish() / local_coeffs.len() as f64))
    };

    ClusteringStats {
        subsampling_seed: seed,
        eligible_nodes,
        sampled_nodes: u64::try_from(local_coeffs.len()).unwrap_or(u64::MAX),
        mean_local_clustering,
    }
}

fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn count_sorted_intersection(a: &[u32], b: &[u32]) -> u64 {
    let mut i = 0;
    let mut j = 0;
    let mut count = 0_u64;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                count += 1;
                i += 1;
                j += 1;
            }
        }
    }
    count
}

fn write_degree_parquet(
    series: &[(&str, &BTreeMap<u64, u64>)],
    parquet_path: &Path,
) -> Result<(), AdapterError> {
    let schema = degree_distributions_arrow_schema();
    let file = File::create(parquet_path)?;
    let props = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();
    let mut writer = ArrowWriter::try_new(file, Arc::clone(&schema), Some(props))?;

    let mut kinds: Vec<String> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut degrees: Vec<u64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut counts: Vec<u64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);

    for &(kind, hist) in series {
        for (&deg, &cnt) in hist {
            kinds.push(kind.to_string());
            degrees.push(deg);
            counts.push(cnt);
            if kinds.len() >= DEFAULT_BATCH_SIZE {
                let cols: Vec<ArrayRef> = vec![
                    Arc::new(StringArray::from(std::mem::take(&mut kinds))),
                    Arc::new(UInt64Array::from(std::mem::take(&mut degrees))),
                    Arc::new(UInt64Array::from(std::mem::take(&mut counts))),
                ];
                let batch = RecordBatch::try_new(Arc::clone(&schema), cols)?;
                writer.write(&batch)?;
            }
        }
    }
    if !kinds.is_empty() {
        let cols: Vec<ArrayRef> = vec![
            Arc::new(StringArray::from(std::mem::take(&mut kinds))),
            Arc::new(UInt64Array::from(std::mem::take(&mut degrees))),
            Arc::new(UInt64Array::from(std::mem::take(&mut counts))),
        ];
        let batch = RecordBatch::try_new(Arc::clone(&schema), cols)?;
        writer.write(&batch)?;
    }
    writer.close()?;
    Ok(())
}

fn write_two_u64_parquet(
    hist: &BTreeMap<u64, u64>,
    schema: Arc<Schema>,
    parquet_path: &Path,
) -> Result<(), AdapterError> {
    let file = File::create(parquet_path)?;
    let props = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();
    let mut writer = ArrowWriter::try_new(file, Arc::clone(&schema), Some(props))?;

    let mut keys: Vec<u64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut vals: Vec<u64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);

    for (&k, &v) in hist {
        keys.push(k);
        vals.push(v);
        if keys.len() >= DEFAULT_BATCH_SIZE {
            let cols: Vec<ArrayRef> = vec![
                Arc::new(UInt64Array::from(std::mem::take(&mut keys))),
                Arc::new(UInt64Array::from(std::mem::take(&mut vals))),
            ];
            let batch = RecordBatch::try_new(Arc::clone(&schema), cols)?;
            writer.write(&batch)?;
        }
    }
    if !keys.is_empty() {
        let cols: Vec<ArrayRef> = vec![
            Arc::new(UInt64Array::from(std::mem::take(&mut keys))),
            Arc::new(UInt64Array::from(std::mem::take(&mut vals))),
        ];
        let batch = RecordBatch::try_new(Arc::clone(&schema), cols)?;
        writer.write(&batch)?;
    }
    writer.close()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use tempfile::TempDir;

    use super::*;
    use crate::profile::account::AccountTracker;

    #[test]
    fn triangle_has_clustering_one_and_open_wedge_has_zero() {
        // Closed triangle: 0-1-2-0
        let tri = vec![(0, 1, 1), (1, 2, 1), (2, 0, 1)];
        let c_tri = compute_sampled_local_clustering(3, &tri, 100, 42);
        assert_eq!(c_tri.eligible_nodes, 3);
        assert!((c_tri.mean_local_clustering.unwrap() - 1.0).abs() < 1e-12);

        // Open wedge: 0-1-2 (only node 1 has degree 2, 0 triangles)
        let wedge = vec![(0, 1, 1), (1, 2, 1)];
        let c_wedge = compute_sampled_local_clustering(3, &wedge, 100, 42);
        assert_eq!(c_wedge.eligible_nodes, 1);
        assert!(c_wedge.mean_local_clustering.unwrap().abs() < 1e-12);
    }

    proptest! {
        #[test]
        fn prop_relational_rates_and_wcc_conservation(
            raw_edges in prop::collection::vec((1_u64..15_u64, 1_u64..15_u64), 1..80)
        ) {
            let mut tracker = AccountTracker::new(&["ACH".to_string()], &["USD".to_string()]);
            let mut dense_edges = Vec::with_capacity(raw_edges.len());
            for (u, v) in &raw_edges {
                let (du, dv) = tracker.record_normal_tx(60, 1, *u, 1, *v, 100, "USD", 100, "USD", "ACH");
                dense_edges.push((du, dv));
            }
            let tmp = TempDir::new().unwrap();
            let out = finalize_relational_profile(
                &tracker.accounts,
                dense_edges,
                false,
                100,
                false,
                42,
                &tmp.path().join("deg.parquet"),
                &tmp.path().join("mult.parquet"),
                &tmp.path().join("wcc.parquet"),
            )
            .unwrap();

            let p = out.profile;
            prop_assert!((0.0..=1.0).contains(&p.repeated_counterparty_rate));
            prop_assert!((0.0..=1.0).contains(&p.self_loop_rate));
            prop_assert!((0.0..=1.0).contains(&p.giant_component_fraction));
            if let Some(er) = p.edge_reciprocity {
                prop_assert!((0.0..=1.0).contains(&er));
            }
            if let Some(vr) = p.volume_reciprocity {
                prop_assert!((0.0..=1.0).contains(&vr));
            }
            let sum_unique_out: u64 = out.distinct_out.iter().sum();
            let sum_unique_in: u64 = out.distinct_in.iter().sum();
            prop_assert_eq!(sum_unique_out, p.unique_directed_pairs);
            prop_assert_eq!(sum_unique_in, p.unique_directed_pairs);
        }
    }
}
