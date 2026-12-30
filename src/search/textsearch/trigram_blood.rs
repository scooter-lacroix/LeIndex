//! Narrow native boundary for the optional Blood trigram kernel.

use super::Trigram;
use std::sync::OnceLock;

// The native implementation is tested only over a bounded range, and the
// initial capacity bounds permanent scratch overhead per parallel extractor.
const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_DISTINCT: usize = 16 * 1024;

unsafe extern "C" {
    fn leindex_blood_distinct_trigrams(
        data: *const u8,
        len: usize,
        seen: *mut u64,
        seen_len: usize,
        distinct: *mut Trigram,
        distinct_len: usize,
    ) -> u64;
}

pub(super) enum Extraction {
    Complete,
    Resume(usize),
    Rust,
}

/// Try the native path. On saturation, Rust continues from the first
/// unprocessed window without redoing the native prefix.
pub(super) fn distinct(data: &[u8], seen: &mut [u64], distinct: &mut Vec<Trigram>) -> Extraction {
    struct Dispatch {
        enabled: bool,
        witness: bool,
    }
    static DISPATCH: OnceLock<Dispatch> = OnceLock::new();
    let dispatch = DISPATCH.get_or_init(|| Dispatch {
        enabled: env_flag("LEINDEX_USE_BLOOD") && !env_flag("LEINDEX_DISABLE_BLOOD"),
        witness: env_flag("LEINDEX_BLOOD_WITNESS"),
    });
    let (result, event) = if !dispatch.enabled {
        (Extraction::Rust, "disabled")
    } else if data.len() > MAX_INPUT_BYTES {
        (Extraction::Rust, "above_limit")
    } else {
        let result = extract(data, seen, distinct, MAX_DISTINCT);
        let event = match result {
            Extraction::Complete => "completed",
            Extraction::Resume(_) => "resumed",
            Extraction::Rust => "refused",
        };
        (result, event)
    };
    if dispatch.witness {
        emit_witness(event);
    }
    result
}

fn env_flag(name: &str) -> bool {
    std::env::var_os(name).as_deref() == Some("1".as_ref())
}

#[cold]
fn emit_witness(event: &str) {
    use std::io::Write;
    // Explicit, content-free diagnostics. A closed output stream must not
    // change the indexing result. Timing runs leave the option unset.
    let _ = writeln!(std::io::stderr().lock(), "LEINDEX_BLOOD_WITNESS {event}");
}

fn extract(
    data: &[u8],
    seen: &mut [u64],
    distinct: &mut Vec<Trigram>,
    capacity: usize,
) -> Extraction {
    distinct.resize(capacity.min(data.len().saturating_sub(2)), 0);
    // SAFETY: these initialized slices are disjoint by Rust's borrowing rules,
    // cover precisely the passed element counts and live through the synchronous
    // call. The pinned kernel never retains addresses or touches bytes outside
    // those bounds. Its status and output length are checked before exposure.
    let result = unsafe {
        leindex_blood_distinct_trigrams(
            data.as_ptr(),
            data.len(),
            seen.as_mut_ptr(),
            seen.len(),
            distinct.as_mut_ptr(),
            distinct.len(),
        )
    };
    let resume = (result >> 32) as usize;
    // Both bounds are small enough for usize even on the narrowest Rust
    // target (native builds are x86_64 only). A legitimate resume has filled
    // the buffer and points to a still-valid three-byte window.
    let count = (result as u32) as usize;
    if let Some(start) = resume.checked_sub(1) {
        if count != 0 && count == distinct.len() && start + 3 <= data.len() {
            return Extraction::Resume(start);
        }
    } else if count > 0 && count - 1 <= distinct.len() {
        distinct.truncate(count - 1);
        return Extraction::Complete;
    }
    // A runtime trap need not reach the kernel's cleanup.
    seen.fill(0);
    distinct.clear();
    Extraction::Rust
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::textsearch::trigram::{TRIGRAM_SPACE, literal_trigrams};

    #[test]
    fn test_blood_matches_bytes_and_cleans_scratch_between_calls() {
        let mut seed = 418_533u32;
        let mut seen = vec![0; TRIGRAM_SPACE / 64];
        let mut output = Vec::new();
        for length in [0, 1, 2, 3, 17, 4_096, 32_769, 131_072, MAX_INPUT_BYTES] {
            let data: Vec<u8> = (0..length)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 24) as u8
                })
                .collect();
            let expected = literal_trigrams(&data);
            assert!(matches!(
                extract(&data, &mut seen, &mut output, length),
                Extraction::Complete
            ));
            output.sort_unstable();
            assert_eq!(output, expected);
            assert!(seen.iter().all(|&word| word == 0));
            output.clear();
        }
    }

    #[test]
    fn test_blood_saturation_returns_the_first_unprocessed_window() {
        let mut seen = vec![0; TRIGRAM_SPACE / 64];
        let mut output = Vec::new();
        assert!(matches!(
            extract(b"abcd", &mut seen, &mut output, 1),
            Extraction::Resume(1)
        ));
        assert_eq!(output, literal_trigrams(b"abc"));
        let tri = output[0];
        assert_ne!(seen[(tri >> 6) as usize] & (1u64 << (tri & 63)), 0);
        seen.fill(0);
        output.clear();
        assert!(matches!(
            extract(b"abcd", &mut seen[..16], &mut output, 2),
            Extraction::Rust
        ));
        assert!(output.is_empty());
        assert!(matches!(
            extract(b"abcd", &mut seen, &mut output, 2),
            Extraction::Complete
        ));
        assert_eq!(output, literal_trigrams(b"abcd"));
    }

    #[test]
    fn test_blood_saturated_product_path_matches_high_diversity_input() {
        use crate::search::textsearch::trigram::Extractor;
        let data: Vec<u8> = (0..32768u32)
            .flat_map(|i| [(i >> 8) as u8, i as u8, b'X'])
            .collect();
        let expected = literal_trigrams(&data);
        assert!(expected.len() > MAX_DISTINCT);
        let mut extractor = Extractor::new();
        assert_eq!(extractor.distinct(&data), expected);
        assert_eq!(extractor.distinct(&data), expected);
    }

    #[test]
    fn test_blood_allows_disjoint_parallel_extractors() {
        std::thread::scope(|scope| {
            for id in 0..8u8 {
                scope.spawn(move || {
                    let mut seen = vec![0; TRIGRAM_SPACE / 64];
                    let mut output = Vec::new();
                    let data = [id, 255, 0, b'Z', b'\n', b'x'].repeat(8137);
                    let expected = literal_trigrams(&data);
                    for _ in 0..12 {
                        assert!(matches!(
                            extract(&data, &mut seen, &mut output, MAX_DISTINCT),
                            Extraction::Complete
                        ));
                        output.sort_unstable();
                        assert_eq!(output, expected);
                        output.clear();
                    }
                });
            }
        });
    }
}
