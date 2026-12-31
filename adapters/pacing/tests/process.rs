use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pacing"))
        .args(["1000000", "60"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn check(input: &str, expected: &str) {
    let output = run(input);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}

#[test]
fn first_sample_midweek_uses_cycle_time_without_a_five_hour_limit() {
    check(
        "gemini 999940 1302400 3500\n",
        "gemini weekly=5000,-1500 five_hour=absent limiting_delta_bps=-1500\n",
    );
}

#[test]
fn overlapping_windows_can_limit_different_buckets_independently() {
    check(
        "gemini 1000000 1302400 4000 1000000 1013500 4500\n\
         third-party 1000000 1302400 6500 1000000 1004500 6000\n",
        "gemini weekly=5000,-1000 five_hour=2500,2000 limiting_delta_bps=2000\n\
         third-party weekly=5000,1500 five_hour=7500,-1500 limiting_delta_bps=1500\n",
    );
}

#[test]
fn both_windows_behind_keep_the_smaller_spending_margin() {
    check(
        "third-party 1000000 1302400 1000 1000000 1009000 4500\n",
        "third-party weekly=5000,-4000 five_hour=5000,-500 limiting_delta_bps=-500\n",
    );
}

#[test]
fn simultaneous_resets_require_new_samples() {
    check(
        "gemini 999999 1000001 10000 999999 1000001 9999\n\
         gemini 999999 1000000 10000 999999 1000000 9999\n\
         gemini 1000000 1604800 0 1000000 1018000 0\n",
        "gemini weekly=9999,1 five_hour=9999,0 limiting_delta_bps=1\n\
         gemini weekly=reset five_hour=reset limiting_delta_bps=unknown\n\
         gemini weekly=0,0 five_hour=0,0 limiting_delta_bps=0\n",
    );
}

#[test]
fn expired_short_window_does_not_restart_the_week() {
    check(
        "third-party 1000000 1302400 5000 999990 999999 8000\n",
        "third-party weekly=5000,0 five_hour=reset limiting_delta_bps=unknown\n",
    );
}

#[test]
fn stale_data_in_either_window_withholds_the_combined_signal() {
    check(
        "gemini 999939 1302400 5500 999940 1009000 6000\n\
         gemini 999940 1302400 5500 999939 1009000 6000\n",
        "gemini weekly=stale five_hour=5000,1000 limiting_delta_bps=unknown\n\
         gemini weekly=5000,500 five_hour=stale limiting_delta_bps=unknown\n",
    );
}

#[test]
fn future_sample_and_reset_beyond_cycle_report_skew() {
    check(
        "gemini 1000001 1302400 2500 1000000 18446744073709551615 0\n",
        "gemini weekly=clock-skew five_hour=clock-skew limiting_delta_bps=unknown\n",
    );
}

#[test]
fn impossible_usage_and_reversed_times_are_invalid() {
    check(
        "gemini 1000000 1302400 10001 1000000 999999 0\n",
        "gemini weekly=invalid five_hour=invalid limiting_delta_bps=unknown\n",
    );
}

#[test]
fn unknown_bucket_and_incomplete_window_fail_without_echoing_input() {
    for input in [
        "other 1000000 1302400 5000",
        "gemini 1000000 1302400 5000 1 2",
    ] {
        let output = run(input);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, b"invalid observation on line 1\n");
    }
}
