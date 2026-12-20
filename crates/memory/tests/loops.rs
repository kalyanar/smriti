//! The precision gate for the open-loop rules: a port of GBrain's labelled fixture corpus
//! (`test/google-loop-detect.test.ts`, GBrain is MIT, Copyright (c) 2026 Garry Tan). Every row asserts the
//! exact verdict: no loop, or exactly one loop of the expected type and counterparty. Each case goes through
//! the store (events written, the thread refreshed, mutes as rows), not only the pure function.
//! See THIRD_PARTY_NOTICES. Synthetic data only: GBrain's sample people are renamed to `*@peer.example`; `gemini-notes@google.com`
//! stays, because the rule it pins is an equality match on that system address.
use smriti_memory::events::{self, Channel, Direction, Event, Headers, Who};
use smriti_memory::links::Reach;
use smriti_memory::loops::{self, Filter, LoopType, Mute, Policy, Verdict, Withheld};
use smriti_memory::native::Native;
use smriti_memory::store;
use smriti_memory::time::{DAY_MS, HOUR_MS, days_from_civil};

const ME: &str = "me@home.example";
const ALIAS: &str = "alias@home.example";
const MINE: [&str; 2] = [ME, ALIAS];
const PAT: &str = "pat@peer.example";
const SAM: &str = "sam@peer.example";
const ALI: &str = "ali@peer.example";
const THREAD: &str = "thread-18c2f4a9";

fn now() -> i64 {
    days_from_civil(2026, 8, 25) * DAY_MS + 12 * HOUR_MS
}

#[derive(Clone)]
struct M {
    from: &'static str,
    to: Vec<&'static str>,
    cc: Vec<&'static str>,
    age_h: i64,
    sent: bool,
    body: &'static str,
    subject: &'static str,
    list_unsub: bool,
    cal: Option<&'static str>,
    auto: bool,
    date_ms: Option<i64>,
    labels: Vec<&'static str>,
    precedence: &'static str,
    list_id: bool,
    reply_to: Vec<&'static str>,
}
fn m(from: &'static str, to: &[&'static str], age_h: i64) -> M {
    M {
        from,
        to: to.to_vec(),
        cc: vec![],
        age_h,
        sent: false,
        body: "Can you review the plan?",
        subject: "Quarterly plan",
        list_unsub: false,
        cal: None,
        auto: false,
        date_ms: None,
        labels: vec![],
        precedence: "",
        list_id: false,
        reply_to: vec![],
    }
}
impl M {
    fn sent(mut self, body: &'static str) -> Self {
        self.sent = true;
        self.body = body;
        self
    }
    fn body(mut self, b: &'static str) -> Self {
        self.body = b;
        self
    }
    fn cc(mut self, cc: &[&'static str]) -> Self {
        self.cc = cc.to_vec();
        self
    }
    fn subject(mut self, s: &'static str) -> Self {
        self.subject = s;
        self
    }
    fn list(mut self) -> Self {
        self.list_unsub = true;
        self
    }
    fn cal(mut self, method: Option<&'static str>) -> Self {
        self.cal = method;
        self
    }
    fn auto(mut self) -> Self {
        self.auto = true;
        self
    }
    fn date(mut self, ms: i64) -> Self {
        self.date_ms = Some(ms);
        self
    }
    fn labels(mut self, l: &[&'static str]) -> Self {
        self.labels = l.to_vec();
        self
    }
}

#[derive(Default)]
struct Mutes {
    senders: Vec<&'static str>,
    threads: Vec<&'static str>,
}

/// Writes the thread, applies mutes, refreshes, and returns the verdict and the open loops stored.
fn run(msgs: &[M], mutes: &Mutes, policy: &Policy) -> (Verdict, Vec<(LoopType, String)>) {
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    for (i, x) in msgs.iter().enumerate() {
        let key = format!("msg-{i}");
        let people: Vec<Who> = std::iter::once(x.from)
            .chain(x.to.iter().copied())
            .chain(x.cc.iter().copied())
            .map(|a| Who {
                address: a,
                node: if a.ends_with("@peer.example") {
                    a.split('@').next().unwrap()
                } else {
                    ""
                },
            })
            .collect();
        let e = Event {
            key: &key,
            subject: "",
            section: "mail",
            channel: Channel::Mail,
            thread: THREAD,
            direction: if x.sent {
                Direction::Out
            } else {
                Direction::In
            },
            at_ms: x.date_ms.unwrap_or(now() - x.age_h * HOUR_MS),
            from: x.from,
            to: &x.to,
            cc: &x.cc,
            people: &people,
            title: x.subject,
            body: x.body,
            headers: Headers {
                list_unsubscribe: x.list_unsub,
                list_id: x.list_id,
                precedence: x.precedence,
                reply_to: &x.reply_to,
                auto_submitted: x.auto,
                calendar_method: x.cal,
                labels: &x.labels,
            },
            note: "",
        };
        events::write(&mut db, &e).unwrap();
    }
    for s in &mutes.senders {
        loops::mute(&mut db, Mute::Sender(s), now()).unwrap();
    }
    for t in &mutes.threads {
        loops::mute(&mut db, Mute::Thread(t), now()).unwrap();
    }
    let v = loops::refresh(&mut db, THREAD, &MINE, now(), policy).unwrap();
    let open = loops::list(
        &mut db,
        &Filter {
            open: Some(true),
            ..Filter::default()
        },
        &mut |_: &Reach| true,
        10,
    )
    .unwrap()
    .into_iter()
    .map(|l| (l.loop_type, l.counterparty))
    .collect();
    (v, open)
}

type Expect = Option<(LoopType, &'static str)>;
const IN: LoopType = LoopType::UnansweredInbound;
const OUT: LoopType = LoopType::UnansweredOutbound;

fn corpus() -> Vec<(&'static str, Vec<M>, Mutes, Expect)> {
    let none = Mutes::default;
    let senders = |s: &[&'static str]| Mutes {
        senders: s.to_vec(),
        threads: vec![],
    };
    let threads = |t: &[&'static str]| Mutes {
        senders: vec![],
        threads: t.to_vec(),
    };
    vec![
        // Inbound: I owe the reply.
        (
            "inbound to me in To:, 48h old",
            vec![m(PAT, &[ME], 48)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "inbound 2h old (grace)",
            vec![m(PAT, &[ME], 2)],
            none(),
            None,
        ),
        (
            "inbound exactly at the 24h boundary opens",
            vec![m(PAT, &[ME], 24)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "inbound 23h old (just inside grace)",
            vec![m(PAT, &[ME], 23)],
            none(),
            None,
        ),
        (
            "inbound where I am only in Cc",
            vec![m(PAT, &[SAM], 48).cc(&[ME])],
            none(),
            None,
        ),
        (
            "inbound not addressed to me at all",
            vec![m(PAT, &[SAM], 48)],
            none(),
            None,
        ),
        (
            "inbound with empty To: (pure bcc)",
            vec![m(PAT, &[], 48).cc(&[SAM])],
            none(),
            None,
        ),
        (
            "inbound with List-Unsubscribe (list mail)",
            vec![m("digest@peer.example", &[ME], 48).list()],
            none(),
            None,
        ),
        (
            "inbound from noreply@",
            vec![m("noreply@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from no-reply@",
            vec![m("no-reply@mailer.peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from notifications@",
            vec![m("notifications@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from notification@",
            vec![m("notification@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from mailer-daemon@",
            vec![m("mailer-daemon@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from postmaster@",
            vec![m("postmaster@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from donotreply@",
            vec![m("donotreply@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from do-not-reply@",
            vec![m("do-not-reply@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound from calendar-notification@",
            vec![m("calendar-notification@peer.example", &[ME], 48)],
            none(),
            None,
        ),
        (
            "inbound to my alias in To:",
            vec![m(PAT, &[ALIAS], 48)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "inbound to me and others in To:",
            vec![m(PAT, &[ME, SAM], 48)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "mixed: inbound 48h, my reply 36h, their reply 30h: on the latest inbound sender",
            vec![
                m(PAT, &[ME], 48),
                m(ME, &[PAT, SAM], 36).sent("Here you go."),
                m(SAM, &[ME], 30),
            ],
            none(),
            Some((IN, SAM)),
        ),
        (
            "inbound 48h then a fresh noise notification: still on the person",
            vec![m(PAT, &[ME], 48), m("notifications@peer.example", &[ME], 1)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "earlier list mail, latest personal message opens",
            vec![m(PAT, &[ME], 72).list(), m(PAT, &[ME], 48)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "last message is my reply with no question (answered)",
            vec![
                m(PAT, &[ME], 48),
                m(ME, &[PAT], 20).sent("Done, see attached."),
            ],
            none(),
            None,
        ),
        (
            "muted sender",
            vec![m(PAT, &[ME], 48)],
            senders(&[PAT]),
            None,
        ),
        (
            "muted thread",
            vec![m(PAT, &[ME], 48)],
            threads(&[THREAD]),
            None,
        ),
        (
            "another muted sender does not mute this one",
            vec![m(PAT, &[ME], 48)],
            senders(&["zed@peer.example"]),
            Some((IN, PAT)),
        ),
        (
            "another muted thread does not mute this one",
            vec![m(PAT, &[ME], 48)],
            threads(&["thread-ffff"]),
            Some((IN, PAT)),
        ),
        // Outbound: I am waiting on them.
        (
            "my question 96h old",
            vec![m(ME, &[PAT], 96).sent("Any update on the contract?")],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "my question 24h old (72h grace)",
            vec![m(ME, &[PAT], 24).sent("Any update?")],
            none(),
            None,
        ),
        (
            "my question exactly at 72h opens",
            vec![m(ME, &[PAT], 72).sent("Any update?")],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "my question 71h old",
            vec![m(ME, &[PAT], 71).sent("Any update?")],
            none(),
            None,
        ),
        (
            "my outbound without a question (FYI)",
            vec![m(ME, &[PAT], 96).sent("FYI, deck attached.")],
            none(),
            None,
        ),
        (
            "my outbound only to my alias (self-thread)",
            vec![m(ME, &[ALIAS], 96).sent("Note to self: renew domain?")],
            none(),
            None,
        ),
        (
            "all-mine thread, several messages",
            vec![
                m(ME, &[ME], 120).sent("Draft one?"),
                m(ALIAS, &[ME], 96).sent("Draft two?"),
            ],
            none(),
            None,
        ),
        (
            "sent from an address not in mine is still mine",
            vec![m("other@home.example", &[PAT], 96).sent("Did you get my note?")],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "sent without a question is still FYI",
            vec![m("other@home.example", &[PAT], 96).sent("FYI only.")],
            none(),
            None,
        ),
        (
            "question to me and pat: the first recipient not mine",
            vec![m(ME, &[ME, PAT], 96).sent("Thoughts?")],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "question only to me with an outside Cc",
            vec![m(ME, &[ME], 96).cc(&[PAT]).sent("Thoughts?")],
            none(),
            None,
        ),
        (
            "question to two outside recipients: the first",
            vec![m(ME, &[PAT, SAM], 96).sent("Can one of you take this?")],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "outbound to a muted counterparty",
            vec![m(ME, &[PAT], 96).sent("Any update?")],
            senders(&[PAT]),
            None,
        ),
        (
            "outbound on a muted thread",
            vec![m(ME, &[PAT], 96).sent("Any update?")],
            threads(&[THREAD]),
            None,
        ),
        (
            "inbound then my old follow-up question: the last word is my ask",
            vec![
                m(PAT, &[ME], 100),
                m(ME, &[PAT], 96).sent("Does Tuesday work?"),
            ],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "inbound then my fresh question (outbound grace)",
            vec![
                m(PAT, &[ME], 48),
                m(ME, &[PAT], 20).sent("Does Tuesday work?"),
            ],
            none(),
            None,
        ),
        // Degenerate threads.
        ("empty thread", vec![], none(), None),
        (
            "all-zero dates",
            vec![m(PAT, &[ME], 48).date(0), m(SAM, &[ME], 30).date(0)],
            none(),
            None,
        ),
        (
            "a zero-date message beside a valid inbound",
            vec![m(SAM, &[ME], 200).date(0), m(PAT, &[ME], 48)],
            none(),
            Some((IN, PAT)),
        ),
        (
            "nothing but noise senders",
            vec![
                m("noreply@peer.example", &[ME], 96),
                m("notifications@peer.example", &[ME], 48),
            ],
            none(),
            None,
        ),
        // The clock runs from the oldest unanswered message.
        (
            "request 40h and nudge 5h: the clock starts at the request",
            vec![
                m(PAT, &[ME], 40).body("Can you send the deck?"),
                m(PAT, &[ME], 5).body("Bumping this. Any news?"),
            ],
            none(),
            Some((IN, PAT)),
        ),
        (
            "my ask 100h and my follow-up 10h: the clock starts at the ask",
            vec![
                m(ME, &[PAT], 100).sent("Could you confirm the date?"),
                m(ME, &[PAT], 10).sent("Following up on this. Any update?"),
            ],
            none(),
            Some((OUT, PAT)),
        ),
        (
            "fresh request 10h and nudge 2h",
            vec![m(PAT, &[ME], 10), m(PAT, &[ME], 2)],
            none(),
            None,
        ),
        (
            "inbound 40h, my reply 30h, their nudge 5h: the run starts after my reply",
            vec![
                m(PAT, &[ME], 40),
                m(ME, &[PAT], 30).sent("Will do."),
                m(PAT, &[ME], 5),
            ],
            none(),
            None,
        ),
        (
            "CC-only mail 40h then a direct ask 5h: owed from the To: message",
            vec![m(PAT, &[SAM], 40).cc(&[ME]), m(PAT, &[ME], 5)],
            none(),
            None,
        ),
        (
            "my FYI 100h then my question 10h: the ask is fresh",
            vec![
                m(ME, &[PAT], 100).sent("Notes attached."),
                m(ME, &[PAT], 10).sent("Can you review?"),
            ],
            none(),
            None,
        ),
    ]
}

fn check(name: &str, got: &[(LoopType, String)], want: Expect) -> bool {
    let ok = match want {
        None => got.is_empty(),
        Some((t, who)) => got.len() == 1 && got[0].0 == t && got[0].1 == who,
    };
    if !ok {
        eprintln!("FAIL {name}: got {got:?}, want {want:?}");
    }
    ok
}

#[test]
fn the_labelled_corpus_holds_with_zero_false_positives() {
    let cases = corpus();
    assert!(cases.len() >= 40, "corpus has {} cases", cases.len());
    let mut failed = 0;
    for (name, msgs, mutes, want) in &cases {
        let (_, open) = run(msgs, mutes, &Policy::default());
        failed += !check(name, &open, *want) as usize;
    }
    eprintln!(
        "corpus: {} of {} cases pass",
        cases.len() - failed,
        cases.len()
    );
    assert_eq!(failed, 0);
}

#[test]
fn the_summary_carries_the_subject_and_a_quote() {
    let (v, _) = run(
        &[m(PAT, &[ME], 48)
            .subject("Budget review")
            .body("  Can you   send\nover the numbers?  ")],
        &Mutes::default(),
        &Policy::default(),
    );
    let s = &v.open[0];
    assert!(s.summary.contains("Budget review") && s.summary.contains(PAT));
    assert_eq!(s.quote, "Can you send over the numbers?");
    assert_eq!(s.evidence, "msg-0");
    assert_eq!(s.counterparty_node, "pat");
    assert_eq!(s.last_activity_ms, now() - 48 * HOUR_MS);
    let (v, _) = run(
        &[m(PAT, &[ME], 48).subject("Re: Re: Budget")],
        &Mutes::default(),
        &Policy::default(),
    );
    assert!(v.open[0].summary.contains("\"Budget\"") && !v.open[0].summary.contains("Re:"));
    let (v, _) = run(
        &[m(PAT, &[ME], 48).subject("Fwd: Offsite")],
        &Mutes::default(),
        &Policy::default(),
    );
    assert!(v.open[0].summary.contains("\"Offsite\""));
    let (v, _) = run(
        &[m(PAT, &[ME], 48).subject("")],
        &Mutes::default(),
        &Policy::default(),
    );
    assert!(v.open[0].summary.contains("(no subject)"));
    let long: &'static str = Box::leak(format!("{}?", "x".repeat(500)).into_boxed_str());
    let (v, _) = run(
        &[m(PAT, &[ME], 48).body(long)],
        &Mutes::default(),
        &Policy::default(),
    );
    assert_eq!(v.open[0].quote.len(), 200);
}

#[test]
fn n7_regressions() {
    let p = Policy::default;
    let none = Mutes::default;
    // A question mark inside a link is not an ask.
    let (v, _) = run(
        &[m(ME, &[PAT], 100).sent("FYI, the doc: https://docs.example.com/view?id=42")],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty());
    // "Thanks!" to a question neither closes nor restarts the reply-owed loop.
    let (v, _) = run(
        &[
            m(PAT, &[ME], 40).body("Can you send the deck?"),
            m(ME, &[PAT], 30).sent("Thanks!"),
        ],
        &none(),
        &p(),
    );
    assert!(!v.close.contains(&IN));
    assert_eq!(v.open.len(), 1);
    assert_eq!(v.open[0].loop_type, IN);
    assert_eq!(v.open[0].opened_ms, now() - 40 * HOUR_MS);
    // An acknowledgement of a message that asked nothing is still a reply.
    let (v, _) = run(
        &[
            m(PAT, &[ME], 40).body("Here is the deck."),
            m(ME, &[PAT], 30).sent("Thanks!"),
        ],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty());
    assert_eq!(v.close, [IN]);
    // A substantive reply still closes.
    let (v, _) = run(
        &[
            m(PAT, &[ME], 40).body("Can you send the deck?"),
            m(ME, &[PAT], 30).sent("Thanks! Attached is the deck."),
        ],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty());
    assert_eq!(v.close, [IN]);
    // The loop opens at the oldest message that carries the obligation.
    let (v, _) = run(
        &[
            m(PAT, &[ME], 720).body("Can you review this?"),
            m(PAT, &[ME], 30).body("Bumping this."),
        ],
        &none(),
        &p(),
    );
    assert_eq!(v.open[0].opened_ms, now() - 720 * HOUR_MS);
    let (v, _) = run(
        &[
            m(ME, &[PAT], 200).sent("Can you review?"),
            m(ME, &[PAT], 100).sent("Any news?"),
        ],
        &none(),
        &p(),
    );
    assert_eq!(v.open[0].opened_ms, now() - 200 * HOUR_MS);
}

#[test]
fn incoming_that_asks_nothing_opens_nothing() {
    let none = Mutes::default;
    let p = Policy::default;
    for body in [
        "Thanks, noted.",
        "FYI attached",
        "Please find attached the minutes.",
        "Thanks!",
    ] {
        let (v, open) = run(&[m(PAT, &[ME], 48).body(body)], &none(), &p());
        assert!(v.open.is_empty() && open.is_empty(), "{body}");
        assert!(v.held.is_none(), "{body}");
    }
    for body in [
        "Can you send X?",
        "Let me know by Friday",
        "Could you send the deck.",
    ] {
        let (v, open) = run(&[m(PAT, &[ME], 48).body(body)], &none(), &p());
        assert_eq!(open, [(IN, PAT.to_string())], "{body}");
        assert_eq!(v.open[0].opened_ms, now() - 48 * HOUR_MS);
    }
    // My answer, then their thanks: nothing is owed, and their thanks closes my side.
    let (v, open) = run(
        &[
            m(PAT, &[ME], 100).body("Can you send X?"),
            m(ME, &[PAT], 90).sent("Here is X."),
            m(PAT, &[ME], 80).body("Thanks, noted."),
        ],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty() && open.is_empty());
    assert_eq!(v.close, [OUT]);
    // Their ask, then their FYI: still owed, from the ask.
    let (v, _) = run(
        &[
            m(PAT, &[ME], 100).body("Let me know by Friday"),
            m(PAT, &[ME], 50).body("FYI attached"),
        ],
        &none(),
        &p(),
    );
    assert_eq!(v.open[0].loop_type, IN);
    assert_eq!(v.open[0].opened_ms, now() - 100 * HOUR_MS);
    // My request without a question mark waits on them.
    let (v, _) = run(
        &[m(ME, &[PAT], 100).sent("Let me know by Friday")],
        &none(),
        &p(),
    );
    assert_eq!(v.open[0].loop_type, OUT);
}

#[test]
fn auto_submitted_mail() {
    let p = Policy::default;
    let none = Mutes::default;
    let (v, _) = run(
        &[m("tracker@acme.peer.example", &[ME], 100).auto()],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty());
    // An out-of-office auto-reply does not close my real question.
    let (v, _) = run(
        &[
            m(ME, &[PAT], 200).sent("Can you confirm the budget?"),
            m(PAT, &[ME], 100)
                .body("I am out of office until Monday.")
                .auto(),
        ],
        &none(),
        &p(),
    );
    assert_eq!(
        v.open.iter().map(|o| o.loop_type).collect::<Vec<_>>(),
        [OUT]
    );
    assert_eq!(v.close, [IN]);
    let mut by_hand = m(PAT, &[ME], 100);
    by_hand.auto = false;
    let (v, _) = run(&[by_hand], &none(), &p());
    assert_eq!(v.open[0].loop_type, IN);
}

#[test]
fn calendar_system_mail() {
    let p = Policy::default;
    let none = Mutes::default;
    for (method, subject) in [
        ("REQUEST", "Invitation: Team sync @ Fri Aug 21, 2026 1pm"),
        (
            "REQUEST",
            "Updated invitation: Team sync @ Fri Aug 21, 2026 1pm",
        ),
        ("REPLY", "Accepted: 1:1 Ali / Pat"),
        ("REPLY", "Declined: 1:1 Ali / Pat"),
        ("REPLY", "Tentative: 1:1 Ali / Pat"),
        ("CANCEL", "Canceled event: Ali / Pat @ Fri Jun 26"),
    ] {
        let (v, _) = run(
            &[m(ALI, &[ME], 100).subject(subject).cal(Some(method))],
            &none(),
            &p(),
        );
        assert!(v.open.is_empty(), "{subject}");
    }
    // My own calendar response with a question mark opens nothing.
    let (v, _) = run(
        &[m(ME, &[ALI], 200)
            .sent("Does this time still work?")
            .subject("Accepted: Team sync")
            .cal(Some("REPLY"))],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty());
    // An invite does not close a real outbound loop.
    let (v, _) = run(
        &[
            m(ME, &[ALI], 200).sent("Can you confirm the budget?"),
            m(ALI, &[ME], 100)
                .subject("Invitation: Budget sync")
                .cal(Some("REQUEST")),
        ],
        &none(),
        &p(),
    );
    assert_eq!(
        v.open.iter().map(|o| o.loop_type).collect::<Vec<_>>(),
        [OUT]
    );
    assert_eq!(v.close, [IN]);
    // A person's own mail from the same colleague still opens.
    let (v, _) = run(
        &[
            m(ALI, &[ME], 100)
                .subject("Invitation: Team sync")
                .cal(Some("REQUEST")),
            m(ALI, &[ME], 50)
                .subject("Budget question")
                .body("Can you approve the Q3 number?"),
        ],
        &none(),
        &p(),
    );
    assert_eq!(
        (v.open[0].loop_type, v.open[0].counterparty.as_str()),
        (IN, ALI)
    );
    for (subject, opens) in [
        ("Updated invitation: Team sync @ Fri Aug 21", false),
        ("Приглашение: Team sync", false),
        ("Notification: your invoice is ready", true),
        ("Fwd: Invitation: Team sync", true),
        ("Your invitation: what should we do about the venue?", true),
    ] {
        let (v, _) = run(
            &[m(ALI, &[ME], 100)
                .subject(subject)
                .body("Can you confirm receipt?")],
            &none(),
            &p(),
        );
        assert_eq!(!v.open.is_empty(), opens, "{subject}");
    }
    // An unknown METHOD is not a stamp; a bare .ics ("") is a person's file.
    let (v, _) = run(&[m(ALI, &[ME], 100).cal(Some("BOGUS"))], &none(), &p());
    assert_eq!(v.open[0].loop_type, IN);
    let (v, _) = run(
        &[m(ALI, &[ME], 100)
            .subject("Venue contract and invite file")
            .body("Attached the invite file — can you confirm the venue works?")
            .cal(Some(""))],
        &none(),
        &p(),
    );
    assert_eq!(
        (v.open[0].loop_type, v.open[0].counterparty.as_str()),
        (IN, ALI)
    );
    let (v, _) = run(
        &[
            m(ME, &[ALI], 200).sent("Can you send over the invite file?"),
            m(ALI, &[ME], 100)
                .subject("Re: invite file")
                .body("Here it is.")
                .cal(Some("")),
        ],
        &none(),
        &p(),
    );
    assert!(!v.open.iter().any(|o| o.loop_type == OUT));
}

#[test]
fn system_senders_and_bulk_categories() {
    let p = Policy::default;
    let none = Mutes::default;
    let (v, _) = run(
        &[m("gemini-notes@google.com", &[ME], 48)
            .subject("Notes: weekly sync")
            .body("Here are the notes. Any corrections?")],
        &none(),
        &p(),
    );
    assert!(v.open.is_empty());
    let (v, _) = run(
        &[m("gemini-notes@google.com.evil.example", &[ME], 48)],
        &none(),
        &p(),
    );
    assert_eq!(v.open[0].loop_type, IN);
    for label in ["CATEGORY_PROMOTIONS", "CATEGORY_SOCIAL", "CATEGORY_FORUMS"] {
        let (v, _) = run(
            &[m("deals@shop.peer.example", &[ME], 48).labels(&[label])],
            &none(),
            &p(),
        );
        assert!(v.open.is_empty(), "{label}");
    }
    let (v, _) = run(
        &[
            m("deals@shop.peer.example", &[ME], 200)
                .labels(&["CATEGORY_PROMOTIONS"])
                .body("Spring sale is on."),
            m(ME, &["deals@shop.peer.example"], 150)
                .labels(&["CATEGORY_PROMOTIONS"])
                .sent("Is the blue model still available in size 10?"),
            m("deals@shop.peer.example", &[ME], 48)
                .labels(&["CATEGORY_PROMOTIONS"])
                .body("Yes, could you confirm your shipping address?"),
        ],
        &none(),
        &p(),
    );
    assert_eq!(
        (v.open[0].loop_type, v.open[0].counterparty.as_str()),
        (IN, "deals@shop.peer.example")
    );
    let (v, _) = run(
        &[m("billing@vendor.peer.example", &[ME], 48)
            .labels(&["CATEGORY_UPDATES"])
            .body("Could you approve the attached invoice?")],
        &none(),
        &p(),
    );
    assert_eq!(v.open[0].loop_type, IN);
    let (v, _) = run(
        &[
            m("deals@shop.peer.example", &[ME], 100).labels(&["CATEGORY_PROMOTIONS"]),
            m(ME, &["deals@shop.peer.example"], 2)
                .labels(&["CATEGORY_PROMOTIONS"])
                .sent("Done, thanks for the details."),
        ],
        &none(),
        &p(),
    );
    assert_eq!(v.close, [IN]);
    assert!(v.open.is_empty());
    let (v, _) = run(
        &[
            m("gemini-notes@google.com", &[ME], 60).subject("Notes: planning"),
            m(PAT, &[ME], 48)
                .subject("Re: planning")
                .body("Can you send the budget sheet?"),
        ],
        &none(),
        &p(),
    );
    assert_eq!(
        (v.open[0].loop_type, v.open[0].counterparty.as_str()),
        (IN, PAT)
    );
}

#[test]
fn positively_automated_mail_and_reciprocity() {
    let none = Mutes::default;
    const BANK: &str = "alerts@notify.bank.peer.example";
    let alert = || {
        m(BANK, &[ME], 48)
            .subject("Your balance alert")
            .body("Your available balance is below the threshold you set. Review it?")
    };
    let mut variants = Vec::new();
    for prec in ["bulk", "list", "junk"] {
        let mut a = alert();
        a.precedence = prec;
        variants.push(a);
    }
    let mut a = alert();
    a.list_id = true;
    variants.push(a);
    let mut a = alert();
    a.reply_to = vec!["no-reply@bank.peer.example"];
    variants.push(a);
    for a in variants {
        let (v, _) = run(&[a], &none(), &Policy::default());
        assert!(v.open.is_empty() && v.held.is_none());
        assert_eq!(
            v.withheld,
            Some((Withheld::AutomatedMail, BANK.to_string()))
        );
    }
    let mut bulk = alert();
    bulk.precedence = "bulk";
    let (v, _) = run(
        &[m(ME, &[BANK], 100).sent("Can you raise my limit?"), bulk],
        &none(),
        &Policy::default(),
    );
    assert_eq!(v.close, [OUT]);
    assert!(v.open.is_empty());
    const FOUNDER: &str = "founder@startup.peer.example";
    let (v, _) = run(
        &[m(FOUNDER, &[ME], 48)
            .labels(&["CATEGORY_PERSONAL"])
            .subject("Intro: seed round")
            .body("Would you have 20 minutes next week to hear about what we are building?")],
        &none(),
        &Policy::default(),
    );
    assert_eq!(v.open[0].counterparty, FOUNDER);
    assert!(v.withheld.is_none());
    let intro = || {
        m(FOUNDER, &[ME], 48)
            .labels(&["CATEGORY_UPDATES"])
            .subject("Intro: seed round")
            .body("Would you have 20 minutes next week?")
    };
    let (v, _) = run(&[intro()], &none(), &Policy::default());
    assert_eq!(v.open[0].counterparty, FOUNDER);
    let (v, _) = run(
        &[intro()],
        &none(),
        &Policy {
            owner_wrote_to: Some(vec![]),
        },
    );
    assert!(v.open.is_empty());
    assert_eq!(
        v.withheld,
        Some((Withheld::UpdatesWithoutReciprocity, FOUNDER.to_string()))
    );
    let (v, _) = run(
        &[intro()],
        &none(),
        &Policy {
            owner_wrote_to: Some(vec![FOUNDER.to_string()]),
        },
    );
    assert_eq!(v.open[0].counterparty, FOUNDER);
    let (v, _) = run(
        &[
            m(ME, &["billing@vendor.peer.example"], 100)
                .labels(&["CATEGORY_UPDATES"])
                .sent("Please resend the invoice."),
            m("billing@vendor.peer.example", &[ME], 48)
                .labels(&["CATEGORY_UPDATES"])
                .body("Attached. Can you approve it?"),
        ],
        &none(),
        &Policy {
            owner_wrote_to: Some(vec![]),
        },
    );
    assert_eq!(v.open[0].counterparty, "billing@vendor.peer.example");
}

/// The store side: a grace hold opens on a later sweep; access is the evidence's brain; a mute closes
/// (`muted`) and an unmute reopens what still holds; a turn flip closes and the loop is kept.
#[test]
fn stored_loops_close_by_state_and_are_kept() {
    let mut db = Native::in_memory().unwrap();
    store::create(&mut db).unwrap();
    let people = [Who {
        address: PAT,
        node: "pat",
    }];
    let ev = |key: &'static str,
              from: &'static str,
              to: &'static [&'static str],
              dir: Direction,
              at: i64,
              body: &'static str| Event {
        key,
        subject: "",
        section: "mail",
        channel: Channel::Mail,
        thread: THREAD,
        direction: dir,
        at_ms: at,
        from,
        to,
        cc: &[],
        people: &people,
        title: "Lease",
        body,
        headers: Headers::default(),
        note: "",
    };
    let t0 = now();
    events::write(
        &mut db,
        &ev(
            "a",
            PAT,
            &[ME],
            Direction::In,
            t0,
            "Can you sign the lease?",
        ),
    )
    .unwrap();
    let p = Policy::default();
    let v = loops::refresh(&mut db, THREAD, &MINE, t0 + HOUR_MS, &p).unwrap();
    assert!(v.open.is_empty() && v.held.is_some());
    assert_eq!(
        loops::sweep(&mut db, &MINE, i64::MAX, t0 + 25 * HOUR_MS, &p).unwrap(),
        1
    );
    let all =
        |db: &mut Native| loops::list(db, &Filter::default(), &mut |_: &Reach| true, 10).unwrap();
    let l = all(&mut db);
    assert_eq!(
        (l.len(), l[0].open, l[0].counterparty_node.as_str()),
        (1, true, "pat")
    );
    let hidden = loops::list(
        &mut db,
        &Filter::default(),
        &mut |r: &Reach| !matches!(r, Reach::Record(x) if x.section == "mail"),
        10,
    )
    .unwrap();
    assert!(hidden.is_empty());
    assert_eq!(
        loops::mute(&mut db, Mute::Sender(PAT), t0 + 26 * HOUR_MS).unwrap(),
        1
    );
    assert_eq!(all(&mut db)[0].closed_by.as_deref(), Some("muted"));
    loops::unmute(&mut db, Mute::Sender(PAT), &MINE, t0 + 27 * HOUR_MS, &p).unwrap();
    assert!(all(&mut db)[0].open);
    events::write(
        &mut db,
        &ev(
            "b",
            ME,
            &[PAT],
            Direction::Out,
            t0 + 30 * HOUR_MS,
            "Signed, attached.",
        ),
    )
    .unwrap();
    loops::refresh(&mut db, THREAD, &MINE, t0 + 31 * HOUR_MS, &p).unwrap();
    let l = all(&mut db);
    assert_eq!(
        (l.len(), l[0].open, l[0].closed_by.as_deref()),
        (1, false, Some("reply_detected"))
    );
    // A retried write of the same message adds nothing; another under the key is refused.
    let (_, new) = events::write(
        &mut db,
        &ev(
            "b",
            ME,
            &[PAT],
            Direction::Out,
            t0 + 30 * HOUR_MS,
            "Signed, attached.",
        ),
    )
    .unwrap();
    assert!(!new);
    assert!(events::write(&mut db, &ev("b", ME, &[PAT], Direction::Out, 1, "Other.")).is_err());
}
