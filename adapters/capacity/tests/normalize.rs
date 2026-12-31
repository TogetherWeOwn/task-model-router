use capacity::{Bucket::*, Capacity, Error, Status, Window, normalize};

const HOUR: Window = Window {
    name: "hour",
    observed_at: 90,
    reset_at: 101,
    limit: 10,
    used: 7,
    reserved: 1,
};
const DAY: Window = Window {
    name: "day",
    reset_at: 500,
    limit: 100,
    used: 90,
    reserved: 9,
    ..HOUR
};
const GEMINI: Status = Status {
    bucket: Gemini,
    available: true,
    observed_at: 90,
    windows: &[HOUR, DAY],
};

fn query(windows: &[Window]) -> Result<Capacity, Error> {
    normalize(Gemini, &[Status { windows, ..GEMINI }], &["hour"], 100, 10)
}

#[test]
fn extra_window_with_more_remaining_but_less_free_controls_both_counts() {
    let expected = Ok(Capacity {
        available: true,
        remaining_capacity: 10,
        reserved_capacity: 9,
    });
    assert_eq!(query(&[HOUR, DAY]), expected);
    assert_eq!(query(&[DAY, HOUR]), expected);
}

#[test]
fn a_third_window_can_reduce_free_capacity_to_zero() {
    let week = Window {
        name: "week",
        limit: u64::MAX,
        used: u64::MAX - 5,
        reserved: 5,
        reset_at: 600_000,
        ..HOUR
    };
    assert_eq!(
        query(&[HOUR, DAY, week]),
        Ok(Capacity {
            available: true,
            remaining_capacity: 5,
            reserved_capacity: 5,
        })
    );
}

#[test]
fn equal_free_counts_prefer_smaller_remaining_in_either_order() {
    let day = Window { reserved: 8, ..DAY };
    let expected = Ok(Capacity {
        available: true,
        remaining_capacity: 3,
        reserved_capacity: 1,
    });
    assert_eq!(query(&[HOUR, day]), expected);
    assert_eq!(query(&[day, HOUR]), expected);
}

#[test]
fn availability_and_capacity_are_independent_in_each_bucket() {
    let statuses = [
        Status {
            bucket: ThirdParty,
            available: false,
            windows: &[HOUR],
            ..GEMINI
        },
        Status {
            windows: &[Window {
                reserved: 3,
                ..HOUR
            }],
            ..GEMINI
        },
    ];
    assert_eq!(
        normalize(Gemini, &statuses, &["hour"], 100, 10),
        Ok(Capacity {
            available: true,
            remaining_capacity: 3,
            reserved_capacity: 3
        })
    );
    assert_eq!(
        normalize(ThirdParty, &statuses, &["hour"], 100, 10),
        Ok(Capacity {
            available: false,
            remaining_capacity: 3,
            reserved_capacity: 1
        })
    );
}

#[test]
fn missing_and_ambiguous_observations_cannot_supply_capacity() {
    assert_eq!(
        normalize(ThirdParty, &[GEMINI], &["hour"], 100, 10),
        Err(Error::MissingBucket)
    );
    assert_eq!(
        normalize(Gemini, &[GEMINI; 2], &["hour"], 100, 10),
        Err(Error::DuplicateBucket)
    );
    assert_eq!(
        normalize(Gemini, &[GEMINI], &[], 100, 10),
        Err(Error::MissingWindow)
    );
    assert_eq!(
        normalize(Gemini, &[GEMINI], &["hour", "week"], 100, 10),
        Err(Error::MissingWindow)
    );
    assert_eq!(query(&[]), Err(Error::MissingWindow));
    assert_eq!(query(&[HOUR, HOUR]), Err(Error::DuplicateWindow));
    assert_eq!(
        query(&[HOUR, Window { name: " ", ..DAY }]),
        Err(Error::MissingWindow)
    );
}

#[test]
fn status_freshness_is_local_to_the_requested_bucket() {
    for (observed_at, error) in [(89, Error::Stale), (101, Error::Future)] {
        let other = Status {
            bucket: ThirdParty,
            observed_at,
            ..GEMINI
        };
        let statuses = [other, GEMINI];
        assert_eq!(
            normalize(ThirdParty, &statuses, &["hour"], 100, 10),
            Err(error)
        );
        assert_eq!(
            normalize(Gemini, &statuses, &["hour"], 100, 10),
            Ok(Capacity {
                available: true,
                remaining_capacity: 10,
                reserved_capacity: 9,
            })
        );
    }
}

#[test]
fn even_a_looser_window_must_be_current_and_valid_after_exhaustion() {
    let exhausted = Window {
        used: 10,
        reserved: 0,
        ..HOUR
    };
    assert_eq!(
        query(&[exhausted]),
        Ok(Capacity {
            available: true,
            remaining_capacity: 0,
            reserved_capacity: 0,
        })
    );
    for (window, error) in [
        (
            Window {
                observed_at: 89,
                ..DAY
            },
            Error::Stale,
        ),
        (
            Window {
                observed_at: 101,
                ..DAY
            },
            Error::Future,
        ),
        (
            Window {
                reset_at: 100,
                ..DAY
            },
            Error::Expired,
        ),
        (Window { used: 101, ..DAY }, Error::InvalidUsage),
        (
            Window {
                reserved: u64::MAX,
                ..DAY
            },
            Error::InvalidReserve,
        ),
    ] {
        assert_eq!(query(&[exhausted, window]), Err(error));
    }
}
