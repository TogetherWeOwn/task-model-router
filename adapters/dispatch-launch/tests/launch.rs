use dispatch_launch::{Destination, Receipt, build, observe};
use launch_proof::{Evidence, Usage, Verdict};
use router_dispatch_state::{Provider, Target};

fn target(provider: Provider) -> Target {
    Target {
        provider,
        model: "example".into(),
        effort: "high".into(),
    }
}

#[test]
fn t3_forwards_a_single_explicit_model_and_effort_to_a_new_worktree() {
    for (provider, instance, option) in [
        (Provider::Codex, "codex-auto", "reasoningEffort=high"),
        (Provider::Claude, "claude-auto", "effort=high"),
        (Provider::Antigravity, "antigravity", "thought_level=high"),
    ] {
        let task = Destination::T3 {
            project: "mcp:project".into(),
        };
        let launch = build(&task, "assignment", 1, &target(provider)).unwrap();
        assert_eq!(launch.program, "t3");
        assert_eq!(&launch.args[..2], ["thread", "start"]);
        assert!(
            launch
                .args
                .windows(2)
                .any(|p| p == ["--provider", instance])
        );
        assert!(launch.args.windows(2).any(|p| p == ["--option", option]));
        assert!(launch.args.windows(2).any(|p| p == ["--model", "example"]));
        assert!(
            launch
                .args
                .windows(2)
                .any(|p| p == ["--worktree", "origin/main"])
        );
        assert_eq!(launch.args.last().unwrap(), "-");
        assert_eq!(launch.args.iter().filter(|v| *v == "--model").count(), 1);
    }
    let task = Destination::T3 {
        project: "--help".into(),
    };
    assert!(build(&task, "assignment", 1, &target(Provider::Codex)).is_err());
}

#[test]
fn github_requires_explicit_public_work_and_never_redirects_to_another_harness() {
    let make = |approved| Destination::Github {
        repo: "TogetherWeOwn/test".into(),
        revision: "a".repeat(40),
        public_approved: approved,
        checks: vec!["cargo test --locked".into()],
    };
    assert!(build(&make(false), "job", 1, &target(Provider::Codex)).is_err());
    assert!(build(&make(true), "job", 1, &target(Provider::Antigravity)).is_err());
    let launch = build(&make(true), "job", 1, &target(Provider::Claude)).unwrap();
    assert_eq!(launch.program, "engineering-task");
    for pair in [
        ["--target", "github"],
        ["--harness", "claude"],
        ["--model", "example"],
        ["--effort", "high"],
    ] {
        assert!(launch.args.windows(2).any(|p| p == pair));
    }
}

#[test]
fn a_registry_entry_cannot_finish_a_run_or_prove_an_effort() {
    let receipt = Receipt::T3 {
        thread_id: "mcp:launch:example".into(),
        run_id: Some("run:thread:example:ordinal:1".into()),
    };
    let mut ev = Evidence {
        provider: "codex-auto".into(),
        launch_model: "example".into(),
        launch_effort: Some("high".into()),
        observed_model: Some("example".into()),
        observed_effort: None,
        status: "completed".into(),
        usage: Some(Usage {
            input_tokens: 2,
            output_tokens: 1,
        }),
        verdict: Verdict::Unconfirmed,
    };
    let target = target(Provider::Codex);
    assert!(observe(&receipt, &target, &ev).is_err());
    ev.verdict = Verdict::ModelConfirmed;
    let router_dispatch_state::Event::Stopped { actual, usage, .. } =
        observe(&receipt, &target, &ev).unwrap()
    else {
        panic!()
    };
    assert_eq!(actual.model.as_deref(), Some("example"));
    assert_eq!(actual.effort, None);
    assert_eq!(usage.unwrap().input_tokens, 2);
    ev.launch_effort = Some("low".into());
    assert!(observe(&receipt, &target, &ev).is_err());
}
