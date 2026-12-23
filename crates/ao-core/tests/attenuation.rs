//! PLAN.md 6: "the child's rights are always a subset of the parent's; property test required".

use std::collections::BTreeSet;
use std::time::Duration;

use ao_core::capability::{ParamConstraint, Pattern};
use ao_core::{Access, Budget, Capability, Decision, ParamRule, Scope, ToolGrant, Usd};
use proptest::prelude::*;
use serde_json::{Value, json};
use time::OffsetDateTime;

const TOOLS: [&str; 5] = ["web.search", "web.fetch", "mail.send", "fs.read", "fs.write"];

fn pattern() -> impl Strategy<Value = Pattern> {
    prop::sample::select(vec![
        "*",
        "web.*",
        "fs.*",
        "w*",
        "web.search",
        "web.fetch",
        "mail.send",
        "fs.read",
        "fs.write",
    ])
    .prop_map(|s| Pattern(s.to_owned()))
}

fn rule() -> impl Strategy<Value = ParamConstraint> {
    let any = prop_oneof![
        prop::sample::subsequence(vec![json!("a"), json!("b"), json!("/data/x")], 1..3)
            .prop_map(|v| ("/v", ParamRule::OneOf(v))),
        prop::sample::select(vec!["/data", "/data/x", ""])
            .prop_map(|p| ("/v", ParamRule::Prefix(p.to_owned()))),
        prop::sample::subsequence(vec!["*.good.com", "good.com", "other.org"], 1..3).prop_map(|v| (
            "/url",
            ParamRule::Host(v.into_iter().map(str::to_owned).collect())
        )),
        (0..5i32).prop_map(|m| ("/n", ParamRule::Max(f64::from(m)))),
        (0..8usize).prop_map(|m| ("/v", ParamRule::MaxLen(m))),
    ];
    any.prop_map(|(p, rule)| ParamConstraint {
        param: p.to_owned(),
        rule,
    })
}

fn capability() -> impl Strategy<Value = Capability> {
    let grant = (pattern(), prop::collection::vec(rule(), 0..3), any::<bool>()).prop_map(
        |(tool, constraints, approval)| ToolGrant {
            tool,
            constraints,
            approval,
        },
    );
    let scope = (
        prop::sample::select(vec!["*", "run", "project/*", "project/a", "tenant"]),
        any::<bool>(),
    )
        .prop_map(|(p, w)| if w { Scope::write(p) } else { Scope::read(p) });
    let limits = (0..4u32, 0..4u32, 1..100i64, 1..50u32, 1..1000i64);
    (
        prop::collection::vec(grant, 0..4),
        prop::collection::vec(scope, 0..3),
        prop::collection::vec(pattern(), 0..3),
        prop::collection::vec(pattern(), 0..3),
        prop::collection::btree_set(prop::sample::select(vec!["k1", "k2"]), 0..3),
        limits,
    )
        .prop_map(
            |(tools, memory_scopes, can_message, can_spawn, secrets, l)| Capability {
                tools,
                memory_scopes,
                can_message,
                can_spawn,
                max_children: l.0,
                max_depth: l.1,
                secrets: secrets.into_iter().map(str::to_owned).collect::<BTreeSet<_>>(),
                budget: Budget {
                    usd: Usd(l.2),
                    max_steps: l.3,
                    wall_time: Duration::from_secs(u64::from(l.3)),
                    ..Budget::default()
                },
                expires_at: OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(l.4),
            },
        )
}

fn input() -> impl Strategy<Value = Value> {
    let v = prop::sample::select(vec!["a", "b", "/data", "/data/x/y", "/data/../etc", "/etc"]);
    let url = prop::sample::select(vec![
        "https://good.com/x",
        "https://a.good.com",
        "https://good.com.evil.net",
        "ftp://good.com",
        "https://user@other.org",
    ]);
    (
        prop::option::of(v),
        prop::option::of(url),
        prop::option::of(0..6i32),
    )
        .prop_map(|(v, url, n)| json!({ "v": v, "url": url, "n": n }))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    #[test]
    fn a_child_never_has_a_right_its_parent_lacks(
        parent in capability(),
        req in capability(),
        input in input(),
        at in 0..1200i64,
    ) {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(at);
        let Ok(child) = parent.attenuate(&req) else { return Ok(()) };
        for tool in TOOLS {
            let up = parent.check_tool(tool, &input, now);
            match child.check_tool(tool, &input, now) {
                Decision::Allow => prop_assert_eq!(&up, &Decision::Allow, "{}", tool),
                Decision::NeedsApproval => prop_assert!(!matches!(up, Decision::Deny(_)), "{}", tool),
                Decision::Deny(_) => {}
            }
            // Nor does it get more than it asked for.
            if child.check_tool(tool, &input, now) == Decision::Allow {
                prop_assert_eq!(req.check_tool(tool, &input, now), Decision::Allow);
            }
            prop_assert!(!child.check_message(tool) || parent.check_message(tool));
            prop_assert!(!child.check_spawn(tool) || parent.check_spawn(tool));
        }
        for path in ["run", "project/a", "project/b", "tenant"] {
            for access in [Access::Read, Access::Write] {
                prop_assert!(!child.check_memory(path, access) || parent.check_memory(path, access));
            }
        }
        prop_assert!(child.secrets.is_subset(&parent.secrets));
        prop_assert!(child.budget.fits_in(&parent.budget));
        prop_assert!(child.max_depth < parent.max_depth);
        prop_assert!(child.max_children <= parent.max_children);
        prop_assert!(child.expires_at <= parent.expires_at);
    }

    #[test]
    fn rights_shrink_along_a_whole_chain(caps in prop::collection::vec(capability(), 3..5), input in input()) {
        let now = OffsetDateTime::UNIX_EPOCH;
        let mut current = caps[0].clone();
        for req in &caps[1..] {
            let Ok(next) = current.attenuate(req) else { break };
            current = next;
            for tool in TOOLS {
                if current.check_tool(tool, &input, now) == Decision::Allow {
                    prop_assert_eq!(caps[0].check_tool(tool, &input, now), Decision::Allow);
                }
            }
        }
    }

    #[test]
    fn pattern_intersection_is_exact(a in pattern(), b in pattern()) {
        for name in TOOLS {
            let both = a.matches(name) && b.matches(name);
            prop_assert_eq!(a.intersect(&b).is_some_and(|i| i.matches(name)), both);
        }
    }
}

#[test]
fn host_rules_resist_lookalikes() {
    let r = ParamRule::Host(vec!["*.good.com".into()]);
    assert!(r.accepts(&json!("https://a.good.com/p")));
    assert!(r.accepts(&json!("https://GOOD.com")));
    for bad in [
        "https://good.com.evil.net",
        "https://evilgood.com",
        "https://good.com@evil.net/",
        "https://evil.net/#good.com",
        "https://evil.net\\@good.com",
        "file:///good.com",
        "good.com",
    ] {
        assert!(!r.accepts(&json!(bad)), "{bad}");
    }
}

#[test]
fn prefix_rules_resist_traversal() {
    let r = ParamRule::Prefix("/data/".into());
    assert!(r.accepts(&json!("/data/a..b/c")));
    assert!(!r.accepts(&json!("/data/../etc/passwd")));
    assert!(!r.accepts(&json!("/data/x/..\\..\\etc")));
}

#[test]
fn asking_for_what_the_parent_lacks_is_an_error() {
    let end = OffsetDateTime::UNIX_EPOCH;
    let mut parent = Capability::none(Budget::default(), end);
    parent.max_depth = 1;
    parent.tools = vec![ToolGrant::new("web.*")];
    let mut req = Capability::none(Budget::default(), end);
    req.tools = vec![ToolGrant::new("mail.send")];
    assert!(parent.attenuate(&req).unwrap_err().0.contains("mail.send"));
    parent.max_depth = 0;
    assert!(
        parent
            .attenuate(&Capability::none(Budget::default(), end))
            .is_err()
    );
}
