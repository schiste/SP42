use super::BoundedCache;

#[test]
fn scoped_keys_and_owner_invalidation_do_not_cross_sessions_or_wikis() {
    // No ordering, hashing or cloning bounds on callers' key and value types.
    #[derive(PartialEq, Eq)]
    struct Key(&'static str, &'static str, u64);
    struct Value(u64);

    let mut cache = BoundedCache::new(4, 20, 100);
    for (wiki, owner, value) in [("en", "a", 1), ("fr", "a", 2), ("en", "b", 3)] {
        assert!(cache.insert(Key(wiki, owner, 42), Value(value), 5, 0));
    }
    assert_eq!(cache.get(&Key("fr", "a", 42), 1).unwrap().0, 2);
    assert!(cache.peek(&Key("en", "a", 43), 1).is_none());
    cache.retain(|key, _| key.1 != "a");
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.weight(), 5);
    assert!(cache.get(&Key("en", "a", 42), 1).is_none());
    assert_eq!(cache.remove(&Key("en", "b", 42)).unwrap().0, 3);
    assert!(cache.is_empty());
    assert_eq!(cache.weight(), 0);
}

#[test]
fn only_get_promotes_and_weight_pressure_can_evict_multiple_entries() {
    let mut cache = BoundedCache::new(3, 10, 100);
    for key in 1..=3 {
        assert!(cache.insert(key, key, 3, 0));
    }
    assert_eq!(cache.get(&1, 1), Some(&1));
    let before = cache.clone();
    assert_eq!(cache.peek(&2, 1), Some(&2));
    assert_eq!(cache.get(&5, 1), None);
    assert_eq!(cache, before);
    assert!(cache.insert(4, 4, 1, 2));
    assert_eq!(cache.get(&2, 2), None);
    assert_eq!(cache.weight(), 7);
    assert!(cache.insert(5, 5, 9, 3));
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.get(&4, 3), Some(&4));
    assert_eq!(cache.weight(), 10);
    cache.clear();
    assert_eq!(cache.weight(), 0);
    assert!(cache.is_empty());
}

#[test]
fn replacement_is_immediately_visible_and_oversized_replacement_invalidates() {
    let mut cache = BoundedCache::new(2, 10, 20);
    assert!(cache.insert(1, "old", 7, 0));
    assert!(cache.insert(2, "other", 3, 0));
    assert!(cache.insert(1, "new", 5, 10));
    assert_eq!(cache.peek(&1, 10), Some(&"new"));
    assert_eq!(cache.weight(), 8);
    assert!(!cache.insert(1, "large", 11, 12));
    assert_eq!(cache.get(&1, 12), None);
    assert_eq!(cache.get(&2, 12), Some(&"other"));
    assert_eq!(cache.weight(), 3);
}

#[test]
fn hits_do_not_renew_age_and_insertion_sweeps_stale_entries_before_eviction() {
    let mut cache = BoundedCache::new(2, 10, 10);
    assert!(cache.insert(1, 'a', 5, 0));
    assert!(cache.insert(2, 'b', 5, 5));
    assert_eq!(cache.get(&1, 9), Some(&'a'));
    assert_eq!(cache.peek(&1, 10), None);
    assert_eq!(cache.len(), 2);
    assert!(cache.insert(3, 'c', 5, 10));
    assert_eq!(cache.get(&2, 10), Some(&'b'));
    assert_eq!(cache.get(&1, 10), None);
    assert_eq!(cache.get(&3, 20), None);
    assert_eq!(cache.weight(), 5);
    assert!(cache.insert(4, 'd', 1, 25));
    assert_eq!(cache.weight(), 1);
}

#[test]
fn future_and_overflowing_ages_miss_without_revival_on_get() {
    let mut cache = BoundedCache::new(4, 10, i64::MAX);
    assert!(cache.insert(1, 'a', 1, 100));
    assert_eq!(cache.peek(&1, 99), None);
    assert_eq!(cache.get(&1, 99), None);
    assert_eq!(cache.get(&1, 100), None);
    assert!(cache.insert(2, 'b', 1, i64::MIN));
    assert_eq!(cache.peek(&2, i64::MAX), None);
    assert_eq!(cache.get(&2, i64::MAX), None);
    assert!(cache.insert(3, 'c', 1, i64::MAX));
    assert_eq!(cache.get(&3, i64::MAX), Some(&'c'));
    assert!(cache.insert(4, 'd', 1, i64::MIN));
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.peek(&3, i64::MIN), None);
}

#[test]
fn largest_weight_never_wraps_and_zero_weight_still_consumes_a_slot() {
    let mut cache = BoundedCache::new(2, usize::MAX, 10);
    assert!(cache.insert(1, 1, 1, 1));
    assert!(cache.insert(2, 2, usize::MAX, 1));
    assert_eq!(cache.get(&1, 1), None);
    assert!(cache.insert(3, 3, 0, 1));
    assert_eq!(cache.weight(), usize::MAX);
    assert!(cache.insert(4, 4, 0, 1));
    assert_eq!(cache.weight(), 0);
    assert_eq!(cache.len(), 2);
}

#[test]
fn zero_limits_and_nonpositive_lifetimes_disable_admission() {
    for (count, weight, ttl) in [(0, 1, 1), (1, 0, 1), (1, 1, 0), (1, 1, -1)] {
        let mut cache = BoundedCache::new(count, weight, ttl);
        assert!(!cache.insert(1, 1, 0, 0));
        assert!(cache.is_empty());
    }
}
