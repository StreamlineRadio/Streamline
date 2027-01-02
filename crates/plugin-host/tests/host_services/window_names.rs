//! The name that a module gives its window, which is the second part of its title.

use super::files_and_connections::ok;
use super::*;

const TITLE: &str = r#"
[ui]
title = { en = "Player", nl = "Speler" }
defaultSize = { width = 400, height = 300 }
"#;

const LETTERS: &str = "A\nB\nC";

impl Rig {
    /// The module in these windows once they run, each with the name that the user gave it.
    fn named_windows(module_id: &str, more: &str, windows: &[(&str, &str)]) -> Self {
        let rig = Self::new(module_id, "kind = \"window\"\n", more);
        rig.follow_named(windows);
        for (window_id, _) in windows {
            rig.wait_until_it_runs(window_id);
        }
        rig
    }

    fn follow_named(&self, windows: &[(&str, &str)]) {
        let windows = windows.iter().map(|(id, title)| ModuleWindow {
            id: (*id).to_owned(),
            module_id: self.module_id.clone(),
            title: (*title).to_owned(),
            settings_json: "{}".to_owned(),
        });
        self.lifecycle.follow(|| windows.collect());
    }

    /// What the module calls the window now.
    fn name_of(&self, window_id: &str) -> Value {
        self.entry(window_id, MODULE_INTERFACE).unwrap()["windowName"].clone()
    }
}

fn assert_refused(answer: &Result<String, CommandError>, error: &str) {
    let Err(CommandError::Failed { reason }) = answer else {
        panic!("{answer:?}");
    };
    assert!(reason.contains(&format!("name: {error:?}")), "{reason}");
}

#[test]
fn a_module_names_its_window_again_and_again() {
    let rig = Rig::named_windows("com.alice.names-again", TITLE, &[("a", ""), ("b", "")]);
    assert_eq!(rig.name_of("a"), Value::Null);

    assert_eq!(rig.act_in("a", "name the window", "Speakers"), ok(""));
    assert_eq!(rig.name_of("a"), "Speakers");
    assert_eq!(rig.name_of("b"), Value::Null, "each has its own");

    assert_eq!(rig.act_in("a", "name the window", "Headphones"), ok(""));
    assert_eq!(rig.name_of("a"), "Headphones");

    assert_eq!(rig.act_in("a", "name the window", ""), ok(""));
    assert_eq!(rig.name_of("a"), Value::Null);
}

#[test]
fn a_module_finds_the_first_letter_that_no_other_window_has() {
    let windows = [("a", ""), ("b", ""), ("c", ""), ("user", "B")];
    let rig = Rig::named_windows("com.alice.letters", TITLE, &windows);
    let letter = |window_id: &str| rig.act_in(window_id, "name it after the first free", LETTERS);

    assert_eq!(letter("a"), ok("A"));
    assert_eq!(letter("b"), ok("C"), "the user gave a window the B");
    assert_eq!(letter("b"), ok("C"), "it keeps what it has");
    assert_refused(&letter("c"), "all-taken");
    assert_eq!(rig.name_of("c"), Value::Null);

    rig.follow_named(&[("b", ""), ("c", ""), ("user", "B")]);

    assert_eq!(
        letter("b"),
        ok("C"),
        "also when an earlier one is free again"
    );
    assert_eq!(letter("c"), ok("A"));
}

#[test]
fn a_singleton_names_all_its_windows() {
    let more = format!("singleton = true\n{TITLE}");
    let rig = Rig::named_windows("com.alice.one-for-all", &more, &[("a", ""), ("b", "")]);
    let of_all = |what: &str, text: &str| rig.act(what, text);

    assert_eq!(of_all("name the window", "Main"), ok(""));
    assert_eq!([rig.name_of("a"), rig.name_of("b")], ["Main", "Main"]);
    assert_eq!(of_all("name it after the first free", LETTERS), ok("A"));
    assert_eq!([rig.name_of("a"), rig.name_of("b")], ["A", "A"]);
}

#[test]
fn a_module_without_a_window_has_none_to_name() {
    let rig = Rig::headless("com.alice.no-window-to-name");

    let answer = rig.act("name the window", "Main");

    assert_refused(&answer, "no-window");
}

#[test]
fn a_module_that_names_its_window_too_often_has_to_wait() {
    let rig = Rig::named_windows("com.alice.names-a-lot", TITLE, &[("a", "")]);

    for number in 0..10 {
        let name = number.to_string();
        assert_eq!(rig.act_in("a", "name the window", &name), ok(""));
        assert_eq!(
            rig.act_in("a", "name the window", &name),
            ok(""),
            "the same"
        );
    }
    // A second may have passed by now, and then it has one more.
    let mut more = (10..13).map(|number| rig.act_in("a", "name the window", &number.to_string()));
    let refused = more.find(Result::is_err).expect("a refusal");
    assert_refused(&refused, "busy");
    wait_until("it may again", || {
        rig.act_in("a", "name the window", "later").is_ok()
    });
    assert_eq!(rig.name_of("a"), "later");
}

#[test]
fn a_module_names_its_window_while_it_starts_and_one_that_hangs_then_leaves_it_without_a_name() {
    let setting = "[[settings]]\nkey = \"atStart\"\nlabel = \"At the start\"\n\
        type = \"text\"\nmaxLength = 100\ndefault = \"\"\n";
    let rig = Rig::new(
        "com.alice.names-at-start",
        "kind = \"window\"\n",
        &format!("{TITLE}{setting}"),
    );

    rig.follow(&[
        ("named", r#"{ "atStart": "name the window: Main" }"#),
        ("hung", r#"{ "atStart": "never stop: " }"#),
    ]);

    wait_until("it has its name", || rig.name_of("named") == "Main");
    wait_until("the other one stopped", || rig.status("hung") == "stopped");
    assert_eq!(rig.name_of("hung"), Value::Null);
    assert_eq!(rig.status("named"), "running");
    assert_eq!(rig.name_of("named"), "Main");
}
