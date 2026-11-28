//! Keyword biasing for the beam search (Dicte addition, not in upstream tinyasr).
//!
//! The host gives words it expects (names, terms, its user's vocabulary). Each is cut into the
//! model's pieces in every way the vocabulary allows (up to a limit) and the cuts go into a prefix
//! tree. A hypothesis carries its place in the tree: a token that goes one step deeper earns
//! `weight`; a match that stops before the end of a word gives back what it earned, so only
//! complete keywords keep the bonus. This is the usual contextual biasing of transducers.
//!
//! Only the full-context pass (beam > 1) is biased; the live streaming text is greedy.

use alloc::string::String;
use alloc::vec::Vec;

use crate::Models;

/// Most piece sequences kept for one keyword.
const MAX_CUTS: usize = 16;

#[derive(Default)]
struct Node {
    /// (token id, child node), sorted by id.
    next: Vec<(u32, u32)>,
    /// A keyword ends here.
    end: bool,
}

/// A hypothesis' place in the tree and the bonus it would give back if the match broke off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BiasState {
    node: u32,
    pub(crate) pending: f32,
}

/// The keywords of a recognition, ready for the beam search.
pub struct Bias {
    nodes: Vec<Node>,
    weight: f32,
    keywords: usize,
}

impl Bias {
    /// `weight`: bonus (log-probability) per keyword token. With the en-fa model 4.5 recognised a
    /// set of unusual names without disturbing other text; from about 6 keywords start to replace
    /// words that only sound alike.
    pub fn new(m: &Models, keywords: &[&str], weight: f32) -> Bias {
        let pieces = &m.asr.pieces;
        let mut by_text: Vec<(&str, u32)> = pieces.iter().enumerate().map(|(i, p)| (p.as_str(), i as u32)).collect();
        by_text.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let longest = pieces.iter().map(|p| p.chars().count()).max().unwrap_or(1);

        let mut bias = Bias { nodes: alloc::vec![Node::default()], weight, keywords: 0 };
        for keyword in keywords {
            let mut added = false;
            for spelling in spellings(keyword) {
                for cut in cuts(&spelling, &by_text, longest) {
                    bias.insert(&cut);
                    added = true;
                }
            }
            bias.keywords += added as usize;
        }
        for node in &mut bias.nodes {
            node.next.sort_unstable_by_key(|&(id, _)| id);
        }
        bias
    }

    /// Keywords that could be cut into the model's pieces.
    pub fn len(&self) -> usize {
        self.keywords
    }

    pub fn is_empty(&self) -> bool {
        self.keywords == 0
    }

    fn insert(&mut self, ids: &[u32]) {
        let mut node = 0usize;
        for &id in ids {
            node = match self.nodes[node].next.iter().find(|&&(i, _)| i == id) {
                Some(&(_, child)) => child as usize,
                None => {
                    self.nodes.push(Node::default());
                    let child = self.nodes.len() - 1;
                    self.nodes[node].next.push((id, child as u32));
                    child
                }
            };
        }
        self.nodes[node].end = true;
    }

    fn child(&self, node: u32, id: u32) -> Option<u32> {
        let next = &self.nodes[node as usize].next;
        next.binary_search_by_key(&id, |&(i, _)| i).ok().map(|k| next[k].1)
    }

    /// Token ids that change the score from `s` beyond the flat `-pending`: the continuations of
    /// the current match and the starts of a new one.
    pub(crate) fn special(&self, s: BiasState) -> impl Iterator<Item = u32> + '_ {
        let here = if s.node != 0 { &self.nodes[s.node as usize].next[..] } else { &[][..] };
        here.iter().chain(self.nodes[0].next.iter()).map(|&(id, _)| id)
    }

    /// The score change for a token that is not in [`Bias::special`].
    pub(crate) fn flat(&self, s: BiasState) -> f32 {
        -s.pending
    }

    /// The score change and new place after token `id` (not blank).
    pub(crate) fn step(&self, s: BiasState, id: u32) -> (f32, BiasState) {
        let w = self.weight;
        let enter = |child: u32, delta: f32, pending: f32| {
            // A completed keyword keeps its bonus; deeper nodes may still lead to a longer one.
            let pending = if self.nodes[child as usize].end { 0.0 } else { pending };
            (delta, BiasState { node: child, pending })
        };
        if s.node != 0 {
            if let Some(child) = self.child(s.node, id) {
                return enter(child, w, s.pending + w);
            }
        }
        // The match (if any) broke off: give its bonus back, and perhaps start a new one.
        match self.child(0, id) {
            Some(child) => enter(child, w - s.pending, w),
            None => (-s.pending, BiasState::default()),
        }
    }
}

/// The ways a keyword may be written by the model: lower case, and for Persian with its
/// half-spaces either kept or as spaces.
fn spellings(keyword: &str) -> Vec<String> {
    let base: String = keyword.trim().to_lowercase();
    if base.is_empty() {
        return Vec::new();
    }
    let mut out = alloc::vec![base.clone()];
    if base.contains('\u{200c}') {
        out.push(base.replace('\u{200c}', " "));
    }
    out
}

/// Piece-id sequences that spell `text` ("▁" before each word): those with the fewest pieces, or
/// one more (the model's own cut is almost always among them; long cuts of single letters are
/// not), at most [`MAX_CUTS`], fewest pieces first.
fn cuts(text: &str, by_text: &[(&str, u32)], longest: usize) -> Vec<Vec<u32>> {
    let marked: String = text.split_whitespace().map(|w| alloc::format!("▁{w}")).collect();
    let bounds: Vec<usize> = marked.char_indices().map(|(i, _)| i).chain(core::iter::once(marked.len())).collect();
    let n = bounds.len() - 1;
    let piece = |i: usize, j: usize| by_text.binary_search_by(|e| e.0.cmp(&marked[bounds[i]..bounds[j]])).ok().map(|k| by_text[k].1);
    // fewest[i]: fewest pieces that spell marked[i..] (usize::MAX: none)
    let mut fewest = alloc::vec![usize::MAX; n + 1];
    fewest[n] = 0;
    for i in (0..n).rev() {
        for j in i + 1..=n.min(i + longest) {
            if fewest[j] != usize::MAX && piece(i, j).is_some() {
                fewest[i] = fewest[i].min(fewest[j] + 1);
            }
        }
    }
    if fewest[0] == usize::MAX {
        return Vec::new();
    }
    let mut out: Vec<Vec<u32>> = Vec::new();
    for budget in [fewest[0], fewest[0] + 1] {
        let mut path = Vec::new();
        walk(0, budget, n, longest, &fewest, &piece, &mut path, &mut out);
    }
    out
}

/// Every cut of marked[i..] in exactly `left` pieces, depth first, longest pieces first.
#[allow(clippy::too_many_arguments)]
fn walk(i: usize, left: usize, n: usize, longest: usize, fewest: &[usize], piece: &dyn Fn(usize, usize) -> Option<u32>, path: &mut Vec<u32>, out: &mut Vec<Vec<u32>>) {
    if out.len() >= MAX_CUTS {
        return;
    }
    if i == n {
        if left == 0 {
            out.push(path.clone());
        }
        return;
    }
    if left == 0 || fewest[i] > left {
        return;
    }
    for j in (i + 1..=n.min(i + longest)).rev() {
        if fewest[j] == usize::MAX || fewest[j] + 1 > left {
            continue;
        }
        if let Some(id) = piece(i, j) {
            path.push(id);
            walk(j, left - 1, n, longest, fewest, piece, path, out);
            path.pop();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn tree(cuts: &[&[u32]], weight: f32) -> Bias {
        let mut b = Bias { nodes: alloc::vec![Node::default()], weight, keywords: cuts.len() };
        for c in cuts {
            b.insert(c);
        }
        for node in &mut b.nodes {
            node.next.sort_unstable_by_key(|&(id, _)| id);
        }
        b
    }

    #[test]
    fn a_complete_keyword_keeps_its_bonus() {
        let b = tree(&[&[5, 6, 7]], 1.0);
        let s = BiasState::default();
        let (d1, s) = b.step(s, 5);
        let (d2, s) = b.step(s, 6);
        let (d3, s) = b.step(s, 7);
        assert_eq!((d1, d2, d3), (1.0, 1.0, 1.0));
        assert_eq!(s.pending, 0.0);
        // Whatever follows, nothing is taken back.
        let (d4, _) = b.step(s, 9);
        assert_eq!(d4, 0.0);
    }

    #[test]
    fn a_broken_match_gives_its_bonus_back() {
        let b = tree(&[&[5, 6, 7]], 1.0);
        let (_, s) = b.step(BiasState::default(), 5);
        let (_, s) = b.step(s, 6);
        assert_eq!(s.pending, 2.0);
        let (d, s) = b.step(s, 9);
        assert_eq!(d, -2.0);
        assert_eq!(s, BiasState::default());
        assert_eq!(b.flat(s), 0.0);
    }

    #[test]
    fn a_break_can_start_another_keyword() {
        let b = tree(&[&[5, 6], &[8, 9]], 1.0);
        let (_, s) = b.step(BiasState::default(), 5);
        let (d, s) = b.step(s, 8);
        assert_eq!(d, 0.0); // -1 given back, +1 for the new start
        assert_eq!(s.pending, 1.0);
    }

    #[test]
    fn cuts_follow_the_vocabulary() {
        let mut v = alloc::vec![("▁di", 1), ("c", 2), ("te", 3), ("▁dic", 4), ("▁", 5), ("dicte", 6)];
        v.sort_unstable_by(|a, b| a.0.cmp(b.0));
        // fewest pieces first: "▁dic"+"te" and "▁"+"dicte" (2), then "▁di"+"c"+"te" (3)
        let got = cuts("dicte", &v, 6);
        assert_eq!(got.len(), 3);
        assert!(got[..2].contains(&alloc::vec![4, 3]) && got[..2].contains(&alloc::vec![5, 6]));
        assert_eq!(got[2], alloc::vec![1, 2, 3]);
        assert!(cuts("xyz", &v, 6).is_empty());
    }
}
