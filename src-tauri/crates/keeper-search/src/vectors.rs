//! The passages' vectors in memory (JS/AD-3): whole numbers of eight bits,
//! compared one by one. 55 000 passages of 384 numbers are 21 MB and take
//! some ten milliseconds; an approximate index would save little and could
//! miss.

use crate::meaning::Meaning;

/// The vectors of one block. A block is taken whole, so growing never
/// copies what is held nor reserves twice as much.
const BLOCK: usize = 1024;

/// `vector` in eight bits a number, its longest number 127: a cosine needs
/// only its direction. `None` for one with no direction.
pub fn quantised(vector: &[f32]) -> Option<Vec<i8>> {
    let most = vector.iter().fold(0.0_f32, |most, v| most.max(v.abs()));
    let fits = most.is_finite() && most > 0.0 && vector.iter().all(|v| v.is_finite());
    fits.then(|| {
        vector
            .iter()
            .map(|v| (v / most * 127.0).round() as i8)
            .collect()
    })
}

pub fn length(vector: &[i8]) -> f32 {
    let squares: i64 = vector.iter().map(|v| i64::from(*v) * i64::from(*v)).sum();
    (squares as f32).sqrt()
}

/// Vectors of one width, each under the number of what it stands for.
pub struct Vectors {
    width: usize,
    /// How they are read.
    pub meaning: Meaning,
    blocks: Vec<Vec<i8>>,
    ids: Vec<i64>,
    lengths: Vec<f32>,
}

impl Vectors {
    pub fn new(width: usize, meaning: Meaning) -> Self {
        Self {
            width,
            meaning,
            blocks: Vec::new(),
            ids: Vec::new(),
            lengths: Vec::new(),
        }
    }

    /// `vector`, when it can be compared with the others.
    fn of_ours<'a>(&self, vector: &'a [i8]) -> Option<&'a [i8]> {
        Some(vector).filter(|v| v.len() == self.width && length(v) > 0.0)
    }

    /// Adds `vector` under `id`; one of another width or with no direction
    /// is left out.
    pub fn add(&mut self, id: i64, vector: &[i8]) {
        let Some(vector) = self.of_ours(vector).and_then(|v| self.meaning.passage(v)) else {
            return;
        };
        let length = length(&vector);
        if self.ids.len() == self.blocks.len() * BLOCK {
            self.blocks.push(Vec::with_capacity(BLOCK * self.width));
        }
        if let Some(block) = self.blocks.last_mut() {
            block.extend_from_slice(&vector);
            self.ids.push(id);
            self.lengths.push(length);
        }
    }

    /// Drops every vector whose id `gone` names, its place taken by the last.
    pub fn drop_where(&mut self, gone: impl Fn(i64) -> bool) {
        for at in (0..self.ids.len()).rev() {
            if self.ids.get(at).is_some_and(|id| gone(*id)) {
                self.drop_at(at);
            }
        }
    }

    fn drop_at(&mut self, at: usize) {
        let Some(last) = self.blocks.last_mut() else {
            return;
        };
        let moved = last.split_off(last.len() - self.width);
        if last.is_empty() {
            self.blocks.pop();
        }
        self.ids.swap_remove(at);
        self.lengths.swap_remove(at);
        // Nothing moves when the last one is the one that goes.
        if at < self.ids.len() {
            let from = at % BLOCK * self.width;
            if let Some(place) = self
                .blocks
                .get_mut(at / BLOCK)
                .and_then(|block| block.get_mut(from..from + self.width))
            {
                place.copy_from_slice(&moved);
            }
        }
    }

    /// Calls `each` with the cosine of `question` and every vector.
    pub fn compare(&self, question: &[i8], mut each: impl FnMut(i64, f32)) {
        let question = self.of_ours(question);
        let Some(question) = question.and_then(|v| self.meaning.question(v)) else {
            return;
        };
        let asked = length(&question);
        // Widened once: the compiler then multiplies eight at a time.
        let question: Vec<i16> = question.iter().map(|v| i16::from(*v)).collect();
        let vectors = self.blocks.iter().flat_map(|b| b.chunks_exact(self.width));
        for ((vector, id), length) in vectors.zip(&self.ids).zip(&self.lengths) {
            let dot: i32 = vector
                .iter()
                .zip(&question)
                .map(|(a, b)| i32::from(i16::from(*a)) * i32::from(*b))
                .sum();
            each(*id, dot as f32 / (length * asked));
        }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// The memory held, spare room included.
    pub fn bytes(&self) -> usize {
        self.blocks.iter().map(Vec::capacity).sum::<usize>()
            + self.ids.capacity() * size_of::<i64>()
            + self.lengths.capacity() * size_of::<f32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(vectors: &Vectors, question: &[f32]) -> Vec<(i64, f32)> {
        let mut out = Vec::new();
        let question = quantised(question).expect("a direction");
        vectors.compare(&question, |id, cosine| out.push((id, cosine)));
        out.sort_by_key(|(id, _)| *id);
        out
    }

    #[test]
    fn a_cosine_is_what_it_is_in_floating_point() {
        let a: Vec<f32> = (0..384_u16)
            .map(|i| (f32::from(i) * 0.37).sin() * 0.05)
            .collect();
        let b: Vec<f32> = (0..384_u16)
            .map(|i| (f32::from(i) * 0.31).cos() * 0.05 + 0.01)
            .collect();
        let dot: f32 = a.iter().zip(&b).map(|(a, b)| a * b).sum();
        let length = |v: &[f32]| v.iter().map(|v| v * v).sum::<f32>().sqrt();
        let exact = dot / (length(&a) * length(&b));
        let mut vectors = Vectors::new(384, Meaning::of("plain"));
        vectors.add(1, &quantised(&b).expect("a direction"));
        vectors.add(2, &quantised(&a).expect("a direction"));
        let found = found(&vectors, &a);
        assert!((found[0].1 - exact).abs() < 0.003, "{found:?} {exact}");
        assert!((found[1].1 - 1.0).abs() < 0.000_1);
    }

    #[test]
    fn what_is_dropped_is_gone_and_the_rest_keep_their_vectors() {
        let mut vectors = Vectors::new(2, Meaning::of("plain"));
        let one = |i: i64| {
            let angle = i as f32 * 0.000_5;
            [angle.cos(), angle.sin()]
        };
        for i in 0..3_000 {
            vectors.add(i, &quantised(&one(i)).expect("a direction"));
        }
        vectors.drop_where(|id| id % 3 != 0);
        assert_eq!(vectors.len(), 1_000);
        assert_eq!(vectors.blocks.len(), 1);
        for (id, cosine) in found(&vectors, &one(1_500)) {
            assert_eq!(id % 3, 0);
            let exact = ((id - 1_500) as f32 * 0.000_5).cos();
            assert!((cosine - exact).abs() < 0.02, "{id} {cosine} {exact}");
        }
        vectors.drop_where(|_| true);
        assert_eq!((vectors.len(), vectors.blocks.len()), (0, 0));
        vectors.add(7, &[1, 2]);
        assert_eq!(vectors.len(), 1);
    }

    #[test]
    fn a_vector_with_no_direction_is_no_vector() {
        assert_eq!(quantised(&[0.0, 0.0]), None);
        assert_eq!(quantised(&[f32::NAN, 1.0]), None);
        assert_eq!(quantised(&[]), None);
        let mut vectors = Vectors::new(2, Meaning::of("plain"));
        vectors.add(1, &[0, 0]);
        vectors.add(1, &[1, 1, 1]);
        assert_eq!(vectors.len(), 0);
        vectors.compare(&[1, 1, 1], |_, _| panic!("another width"));
    }
}
