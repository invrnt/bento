//! Average-linkage agglomerative clustering on cosine distance, cut at a threshold: two groups merge while the mean
//! distance between their faces is at most `threshold`. Uses the nearest-neighbour chain algorithm (O(n²) time and
//! memory), which is exact for average linkage because it is reducible. A product version would cluster
//! incrementally instead of keeping an n × n matrix.

/// SFace's best cut on the measured sets (`docs/research/face-models-2026.md`): 0.575-0.6 cosine distance.
pub const DEFAULT_THRESHOLD: f32 = 0.6;

/// Cluster label of each vector (labels are `0..k`, in order of first appearance). Vectors must be unit length.
pub fn cluster(vectors: &[Vec<f32>], threshold: f32) -> Vec<usize> {
    let n = vectors.len();
    if n == 0 {
        return Vec::new();
    }
    let mut dist = vec![0f32; n * n];
    for i in 0..n {
        for j in i + 1..n {
            let dot: f32 = vectors[i].iter().zip(&vectors[j]).map(|(a, b)| a * b).sum();
            let d = (1.0 - dot).max(0.0);
            dist[i * n + j] = d;
            dist[j * n + i] = d;
        }
    }
    let mut size = vec![1usize; n];
    let mut active = vec![true; n];
    let mut parent: Vec<usize> = (0..n).collect();
    let mut chain: Vec<usize> = Vec::new();
    let mut remaining = n;
    while remaining > 1 {
        if chain.is_empty() {
            chain.push((0..n).find(|&i| active[i]).unwrap_or(0));
        }
        let a = chain[chain.len() - 1];
        let previous = chain.len().checked_sub(2).map(|i| chain[i]);
        // Nearest active neighbour of `a`, preferring the previous chain element on ties so the chain terminates.
        let mut best = usize::MAX;
        let mut best_d = f32::INFINITY;
        for j in 0..n {
            if j == a || !active[j] {
                continue;
            }
            let d = dist[a * n + j];
            if d < best_d || (d == best_d && Some(j) == previous) {
                best = j;
                best_d = d;
            }
        }
        if Some(best) == previous {
            chain.truncate(chain.len() - 2);
            if best_d <= threshold {
                let root_a = find(&mut parent, a);
                let root_b = find(&mut parent, best);
                parent[root_b] = root_a;
            }
            // Lance-Williams update for average linkage; `a` becomes the merged group.
            let (sa, sb) = (size[a] as f32, size[best] as f32);
            for k in 0..n {
                if active[k] && k != a && k != best {
                    let d = (sa * dist[a * n + k] + sb * dist[best * n + k]) / (sa + sb);
                    dist[a * n + k] = d;
                    dist[k * n + a] = d;
                }
            }
            size[a] += size[best];
            active[best] = false;
            remaining -= 1;
        } else {
            chain.push(best);
        }
    }
    let mut labels = vec![usize::MAX; n];
    let mut next = 0;
    let mut by_root = std::collections::HashMap::new();
    for (i, label) in labels.iter_mut().enumerate() {
        let root = find(&mut parent, i);
        *label = *by_root.entry(root).or_insert_with(|| {
            next += 1;
            next - 1
        });
    }
    labels
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(angle_deg: f32) -> Vec<f32> {
        let r = angle_deg.to_radians();
        vec![r.cos(), r.sin()]
    }

    #[test]
    fn groups_close_vectors_and_keeps_far_ones_apart() {
        let vectors = vec![unit(0.0), unit(5.0), unit(90.0), unit(10.0), unit(95.0), unit(180.0)];
        assert_eq!(cluster(&vectors, 0.1), vec![0, 0, 1, 0, 1, 2]);
    }

    #[test]
    fn average_linkage_blocks_a_chain_single_linkage_would_merge() {
        // Steps of 20°: neighbours are within 0.07 distance, the ends are far apart.
        let vectors: Vec<Vec<f32>> = (0..6).map(|i| unit(20.0 * i as f32)).collect();
        let labels = cluster(&vectors, 0.07);
        assert!(labels.iter().collect::<std::collections::HashSet<_>>().len() > 1);
        assert_eq!(cluster(&vectors, 2.0), vec![0; 6]);
    }

    #[test]
    fn handles_empty_and_single_inputs() {
        assert!(cluster(&[], 0.5).is_empty());
        assert_eq!(cluster(&[unit(0.0)], 0.5), vec![0]);
    }
}
