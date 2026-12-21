//! Perceptual "difference hash" for near-duplicate detection, plus a BK-tree
//! to find all pairs within a Hamming distance without O(n²) comparisons.

use image::{imageops::FilterType, DynamicImage};

/// 64-bit dHash: compare adjacent pixels of a 9×8 grayscale reduction.
pub fn dhash(img: &DynamicImage) -> i64 {
    let small = img.resize_exact(9, 8, FilterType::Triangle).to_luma8();
    let mut h: u64 = 0;
    for y in 0..8 {
        for x in 0..8 {
            let l = small.get_pixel(x, y)[0];
            let r = small.get_pixel(x + 1, y)[0];
            h = (h << 1) | (l < r) as u64;
        }
    }
    h as i64
}

pub fn distance(a: i64, b: i64) -> u32 {
    ((a ^ b) as u64).count_ones()
}

/// BK-tree over Hamming distance.
pub struct BkTree {
    nodes: Vec<(i64, usize, Vec<(u32, usize)>)>, // (hash, payload index, children)
}

impl Default for BkTree {
    fn default() -> Self {
        Self::new()
    }
}

impl BkTree {
    pub fn new() -> Self {
        BkTree { nodes: Vec::new() }
    }

    pub fn insert(&mut self, hash: i64, payload: usize) {
        if self.nodes.is_empty() {
            self.nodes.push((hash, payload, vec![]));
            return;
        }
        let mut cur = 0;
        loop {
            let d = distance(self.nodes[cur].0, hash);
            if let Some(&(_, child)) = self.nodes[cur].2.iter().find(|(cd, _)| *cd == d) {
                cur = child;
            } else {
                let idx = self.nodes.len();
                self.nodes.push((hash, payload, vec![]));
                self.nodes[cur].2.push((d, idx));
                return;
            }
        }
    }

    /// Payloads of all entries within `max` of `hash`.
    pub fn find(&self, hash: i64, max: u32) -> Vec<usize> {
        let mut out = vec![];
        if self.nodes.is_empty() {
            return out;
        }
        let mut stack = vec![0usize];
        while let Some(n) = stack.pop() {
            let (h, payload, children) = &self.nodes[n];
            let d = distance(*h, hash);
            if d <= max {
                out.push(*payload);
            }
            for (cd, c) in children {
                if *cd + max >= d && *cd <= d + max {
                    stack.push(*c);
                }
            }
        }
        out
    }
}

/// Group items whose hashes are within `max` bits (union-find over BK-tree hits).
pub fn group(hashes: &[i64], max: u32) -> Vec<Vec<usize>> {
    let mut tree = BkTree::new();
    for (i, h) in hashes.iter().enumerate() {
        tree.insert(*h, i);
    }
    let mut parent: Vec<usize> = (0..hashes.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for (i, h) in hashes.iter().enumerate() {
        for j in tree.find(*h, max) {
            let (a, b) = (root(&mut parent, i), root(&mut parent, j));
            if a != b {
                parent[a] = b;
            }
        }
    }
    let mut groups: std::collections::HashMap<usize, Vec<usize>> = Default::default();
    for i in 0..hashes.len() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_close_hashes() {
        let hs = [
            0b0000i64,
            0b0001,
            0b0011,
            0x7fff_0000_0000_0000,
            0x7fff_0000_0000_0001,
        ];
        let mut g = group(&hs, 2);
        g.iter_mut().for_each(|x| x.sort());
        g.sort();
        assert_eq!(g, vec![vec![0, 1, 2], vec![3, 4]]);
    }
    #[test]
    fn similar_images_have_close_hashes() {
        let a = DynamicImage::ImageRgb8(image::RgbImage::from_fn(200, 100, |x, y| {
            image::Rgb([(x % 256) as u8, (y * 2) as u8, 0])
        }));
        let b = a.brighten(10);
        let c = DynamicImage::ImageRgb8(image::RgbImage::from_fn(200, 100, |x, _| {
            image::Rgb([255 - (x % 256) as u8, 0, 0])
        }));
        assert!(distance(dhash(&a), dhash(&b)) <= 4);
        assert!(distance(dhash(&a), dhash(&c)) > 20);
    }
}
