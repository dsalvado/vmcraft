#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use serde_json::json;

use super::*;

#[test]
fn a_regular_vm_shows_the_settings_it_keeps_or_the_isolated_preset() {
    let regular = IsolationForm::read(&json!({
        "isolation": "regular",
        "spec": {"isolation": {"cpu_weight": 200}},
    }));
    assert_eq!(regular.preset, "regular");
    assert!(
        regular.dedicated_cores && regular.cache_share,
        "the preset's settings"
    );
    assert_eq!(regular.huge_pages, "2m");
    assert_eq!(regular.cpu_weight, "200");

    let kept = IsolationForm::read(&json!({
        "isolation": "regular",
        "spec": {"isolation": {"saved": {"dedicated_cores": true, "huge_pages": "1g"}}},
    }));
    assert!(kept.dedicated_cores && !kept.emulator_core && !kept.cache_share);
    assert_eq!(kept.huge_pages, "1g");

    let partial = IsolationForm::read(&json!({
        "isolation": "partially-isolated",
        "spec": {"isolation": {"dedicated_cores": true, "emulator_core": true,
                               "numa_bind": true, "huge_pages": "2m"}},
    }));
    assert_eq!(partial.preset, "isolated");
    assert!(!partial.cache_share);
}

#[test]
fn what_the_host_lacks_reads_as_not_here_with_its_reason() {
    let host = IsolationHost::read(&json!({
        "features": [
            {"id": "cache-share", "state": "not-here", "detail": "This processor can't share out its cache."},
            {"id": "huge-pages-2m", "state": "available", "detail": "0 reserved, 0 free (0 MiB)."},
        ],
        "huge_pages_allowance": {"allowed_mib": 4096, "added_mib": 0},
    }));
    assert!(!host.has("cache-share"));
    assert!(host.has("huge-pages-2m"));
    assert!(host.has("numa"), "unlisted: the backend checks");
    assert_eq!(host.allowed_mib, Some(4096));
    let words = host.words("cache-share", "A share.");
    assert!(words.starts_with("Not on this computer"), "{words}");
    assert!(words.contains("Kept off"), "{words}");
    assert!(!IsolationHost::default().read);
}

#[test]
fn held_words_name_cores_qemu_s_core_and_pages() {
    let held = json!({"cores": "1-2", "emulator": "3",
                      "huge_pages": {"size_kib": 2048, "count": 512}, "cache_group": true});
    assert_eq!(
        held_words(&held).unwrap(),
        "cores 1-2, QEMU's work on 3, 1 GiB of huge pages, a cache share"
    );
    assert_eq!(held_words(&json!({"cpu_group": "/x"})), None);
}

#[test]
fn numbers_are_whole_and_empty_is_unset() {
    assert_eq!(optional_number(" ", "CPU weight", MAX_WEIGHT), Ok(0));
    assert_eq!(optional_number("200", "CPU weight", MAX_WEIGHT), Ok(200));
    assert!(optional_number("0", "CPU weight", MAX_WEIGHT).is_err());
    assert!(optional_number("lots", "CPU weight", MAX_WEIGHT).is_err());
}
