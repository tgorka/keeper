//! Half-open byte ranges into the caller's original text. Never decode
//! tokens back to strings: normalization may merge or discard input bytes.

use anyhow::{anyhow, ensure, Result};

use super::{Encoder, OVERLAP};

pub(super) const MAX_INPUT_BYTES: usize = 64 * 1024;
const WINDOW_TOKENS: usize = 416;
const MAX_WINDOW_BYTES: usize = 8 * 1024;

impl Encoder {
    pub(super) fn windows(&self, text: &str) -> Result<Vec<[usize; 2]>> {
        ensure!(text.len() <= MAX_INPUT_BYTES, "window input too long");
        // One untruncated tokenization, without E5 prefixes or special tokens.
        let encoding = self
            .tokenizer
            .encode(text, false)
            .map_err(|_| anyhow!("E5 window tokenization failed"))?;
        ranges(text, encoding.get_offsets())
    }
}

fn ranges(text: &str, offsets: &[(usize, usize)]) -> Result<Vec<[usize; 2]>> {
    ensure!(
        offsets.is_sorted_by_key(|&(start, _)| start)
            && offsets.iter().all(|&(start, end)| start <= end
                && text.is_char_boundary(start)
                && text.is_char_boundary(end)),
        "invalid E5 token offsets"
    );
    let mut windows = Vec::new();
    let mut start = 0;
    let mut covered = 0;
    while covered < text.len() {
        // The next token's start includes any intervening whitespace in
        // this window. Equal starts (normalization expansions) stay together.
        let first = offsets.partition_point(|&(pos, _)| pos < start);
        let boundary = offsets
            .get(first + WINDOW_TOKENS)
            .map_or(text.len(), |o| o.0);
        let limit = text.floor_char_boundary(start + MAX_WINDOW_BYTES);
        let mut end = boundary.min(limit);
        if end <= covered && start < covered {
            // With very sparse offsets, the overlap alone can fill the byte budget.
            start = covered;
            continue;
        }
        ensure!(end > covered, "non-advancing E5 token offsets");
        let mut past = offsets.partition_point(|&(pos, _)| pos < end);
        if limit < boundary && past > first {
            // Prefer a token boundary at the byte cap. A single oversized
            // token or a run of ignored bytes must instead span several ranges.
            let (from, to) = offsets[past - 1];
            if from > covered && to > limit {
                end = from;
                past = offsets.partition_point(|&(pos, _)| pos < end);
            }
        }
        windows.push([start, end]);
        covered = end;
        start = if past - first > OVERLAP && offsets[past - OVERLAP].0 > start {
            offsets[past - OVERLAP].0
        } else {
            end
        };
    }
    Ok(windows)
}

#[cfg(test)]
pub(super) fn check_coverage(text: &str, windows: &[[usize; 2]]) {
    assert_eq!(windows.first().map(|w| w[0]), Some(0));
    assert_eq!(windows.last().map(|w| w[1]), Some(text.len()));
    for &[start, end] in windows {
        assert!(start < end && end - start <= MAX_WINDOW_BYTES);
        assert!(text.get(start..end).is_some());
    }
    for pair in windows.windows(2) {
        let [a, b] = pair[0];
        let [c, d] = pair[1];
        assert!(a < c && c <= b && b < d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_tokens_use_original_byte_positions() -> Result<()> {
        let text = "水".repeat(800);
        let offsets: Vec<_> = (0..800).map(|i| (i * 3, i * 3 + 3)).collect();
        let windows = ranges(&text, &offsets)?;
        assert_eq!(windows, [[0, 1248], [1056, 2304], [2112, 2400]]);
        check_coverage(&text, &windows);
        Ok(())
    }

    #[test]
    fn byte_cap_handles_ignored_bytes_and_oversized_tokens() -> Result<()> {
        let text = "水".repeat(MAX_INPUT_BYTES / 3);
        let sparse = [(3, 6), (text.len() - 6, text.len() - 3)];
        for offsets in [&[][..], &[(0, text.len())], &sparse] {
            let windows = ranges(&text, offsets)?;
            check_coverage(&text, &windows);
            assert_eq!(windows[0], [0, 8190]);
        }
        let windows = ranges(&text, &[(0, 300), (300, 9000)])?;
        assert_eq!(windows[0], [0, 300]);
        check_coverage(&text, &windows);
        assert!(ranges(&text, &[(1, 3)]).is_err());
        Ok(())
    }
}
