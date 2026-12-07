//! Local-only keyboard search, independent of the paired library's display cap.
use crate::store::{self, CacheScope};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    Samples,
    Paired,
    Settings,
    Commands,
}
impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Self::Samples => "Sample notes",
            Self::Paired => "Paired cache · read-only",
            Self::Settings => "Settings",
            Self::Commands => "Commands",
        }
    }
}

#[derive(Clone)]
pub(super) enum Target {
    Sample(usize),
    Paired(CacheScope, String),
    Settings,
    Appearance,
}

pub(super) struct Hit {
    pub target: Target,
    pub group: Group,
    pub title: String,
    pub detail: String,
}

fn token_score(word: &str, text: &str) -> Option<u32> {
    if text == word {
        return Some(0);
    }
    if text.starts_with(word) {
        return Some(4);
    }
    if text.contains(word) {
        return Some(8);
    }
    let word_len = word.chars().count();
    if word_len < 2 {
        return None;
    }
    let mut word = word.chars();
    let first = word.next().unwrap();
    let mut best_gap = 13;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != first {
            continue;
        }
        // Only look far enough to improve the best match. An early loose
        // start must not hide a tighter match later in the title or token.
        let mut rest = word.clone().peekable();
        for (index, candidate) in chars.clone().take(word_len + best_gap - 2).enumerate() {
            if rest.peek() == Some(&candidate) {
                rest.next();
                if rest.peek().is_none() {
                    best_gap = index + 2 - word_len;
                    break;
                }
            }
        }
    }
    (best_gap <= 12).then_some(16 + best_gap as u32)
}

fn score(words: &[&str], title: &str, body: &str) -> Option<u32> {
    let title = title.to_lowercase();
    let title_score = |word: &str| token_score(word, &title);
    let mut body_lower = None;
    words.iter().try_fold(0, |total, word| {
        let rank = title_score(word).or_else(|| {
            let body = body_lower.get_or_insert_with(|| body.to_lowercase());
            if body.contains(word) {
                Some(48)
            } else {
                body.split(|c: char| !c.is_alphanumeric())
                    .filter_map(|token| token_score(word, token))
                    .min()
                    .map(|rank| 48 + rank)
            }
        })?;
        Some(total + rank)
    })
}

fn push(results: &mut Vec<(u32, Hit)>, score: u32, hit: Hit, limit: usize) {
    let at = results.partition_point(|(old, item)| (*old, &item.title) <= (score, &hit.title));
    if at < limit {
        results.insert(at, (score, hit));
        results.truncate(limit);
    }
}

pub(super) fn allow_paired_cache(
    sample_override: bool,
    custom_corpus: bool,
    explicit_mirror: bool,
) -> bool {
    explicit_mirror || !(sample_override || custom_corpus)
}

#[cfg(test)]
#[test]
fn synthetic_overrides_only_search_an_explicit_mirror() {
    assert!(allow_paired_cache(false, false, false));
    assert!(!allow_paired_cache(true, false, false));
    assert!(!allow_paired_cache(false, true, false));
    assert!(allow_paired_cache(true, true, true));
}

pub(super) fn search(
    query: &str,
    samples: Vec<(String, Arc<str>)>,
    include_cache: bool,
) -> (Vec<Hit>, bool) {
    let query: String = query
        .trim()
        .chars()
        .take(256)
        .collect::<String>()
        .to_lowercase();
    let command_mode = query.starts_with('>');
    let words: Vec<_> = query
        .trim_start_matches('>')
        .split_whitespace()
        .take(12)
        .collect();
    let mut sample_hits = Vec::new();
    let mut paired_hits = Vec::new();
    let mut cache_failed = false;
    if !command_mode {
        for (index, (title, body)) in samples.into_iter().enumerate() {
            if let Some(rank) = score(&words, &title, &body) {
                let detail = super::workspace_chrome::snippet(&body, &title);
                push(
                    &mut sample_hits,
                    rank,
                    Hit {
                        target: Target::Sample(index),
                        group: Group::Samples,
                        title,
                        detail,
                    },
                    5,
                );
            }
        }
        if include_cache {
            cache_failed = store::scan_cached(|scope, id, title, body| {
                if let Some(rank) = score(&words, &title, &body) {
                    let detail = super::workspace_chrome::snippet(&body, &title);
                    push(
                        &mut paired_hits,
                        rank,
                        Hit {
                            target: Target::Paired(scope.clone(), id),
                            group: Group::Paired,
                            title: if title.is_empty() {
                                "Untitled note".into()
                            } else {
                                title
                            },
                            detail,
                        },
                        5,
                    );
                }
            })
            .is_err();
            if cache_failed {
                paired_hits.clear();
            }
        }
    }
    let mut commands = Vec::new();
    for (target, title, detail) in [
        (Target::Settings, "Open Settings", "Desktop preferences"),
        (
            Target::Appearance,
            "Appearance",
            "Open Settings → Appearance · theme, dark, light",
        ),
    ] {
        if let Some(rank) = score(&words, title, detail) {
            commands.push((
                rank,
                Hit {
                    target,
                    group: if command_mode {
                        Group::Commands
                    } else {
                        Group::Settings
                    },
                    title: title.into(),
                    detail: detail.into(),
                },
            ));
        }
    }
    commands.sort_by_key(|(rank, _)| *rank);
    let mut groups = [sample_hits, paired_hits, commands];
    if !words.is_empty() {
        groups.sort_by_key(|group| group.first().map_or(u32::MAX, |(rank, _)| *rank));
    }
    (
        groups.into_iter().flatten().map(|(_, hit)| hit).collect(),
        cache_failed,
    )
}

#[cfg(test)]
#[test]
fn fuzzy_match_uses_the_tightest_start_and_keeps_the_gap_limit() {
    assert_eq!(
        token_score("zphr", "zonal instrumentation — zephyr uplink"),
        Some(18)
    );
    assert_eq!(token_score("zphr", "z---p-h-r; zephyr"), Some(18));
    assert_eq!(token_score("øx", "ø------------x"), Some(28));
    assert_eq!(token_score("øx", "ø-------------x"), None);
}

#[cfg(test)]
#[test]
fn fuzzy_title_precedes_body_and_commands_do_not_scan_notes() {
    let (hits, _) = search(
        "boathse",
        vec![
            ("Other".into(), "boathouse".into()),
            ("Boathouse".into(), "empty".into()),
        ],
        false,
    );
    assert!(matches!(hits[0].target, Target::Sample(1)));
    assert!(matches!(hits[1].target, Target::Sample(0)));
    let (hits, _) = search("> app", vec![("Appearance".into(), "app".into())], false);
    assert!(matches!(hits[0].target, Target::Appearance));
    assert!(hits.iter().all(|hit| hit.group == Group::Commands));
    let (hits, _) = search("theme", vec![], false);
    assert!(
        hits.iter()
            .any(|hit| matches!(hit.target, Target::Appearance))
    );
}
