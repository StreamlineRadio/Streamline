//! Small files that take a lot of memory or time to compile. Each has a lot of one thing.

pub(crate) struct Greedy {
    pub what: &'static str,
    /// A component with this many of it.
    pub text: fn(usize) -> String,
    /// This many take more memory than a component may, or many minutes.
    pub too_many: usize,
    /// This many take between 40 and 350 MB.
    pub some: usize,
}

impl Greedy {
    pub fn component(&self, count: usize) -> Vec<u8> {
        wat::parse_str((self.text)(count)).unwrap_or_else(|err| panic!("{}: {err}", self.what))
    }
}

fn module(inside: &str) -> String {
    format!("(component (core module {inside}))")
}

/// Each with its number in the place of `$n`.
fn many(count: usize, part: &str) -> String {
    (0..count)
        .map(|n| part.replace("$n", &n.to_string()))
        .collect()
}

fn thousand() -> String {
    "i32 ".repeat(1_000)
}

pub(crate) const ALL: [Greedy; 16] = [
    Greedy {
        what: "a table to jump with, and variables",
        text: |targets| {
            module(&format!(
                "(func (param i32) (local {}) (block (br_if 0 (local.get 0))
                    {} (br_table {} (local.get 0))) {})",
                thousand(),
                many(901, "(local.set $n (i32.const 1))"),
                "0 ".repeat(targets),
                many(901, "(local.set 0 (i32.add (local.get 0) (local.get $n)))")
            ))
        },
        too_many: 20_000,
        some: 6_000,
    },
    Greedy {
        what: "a large type that goes from one component to another",
        text: |functions| {
            let record = many(9_999, r#"(field "f$n" u8)"#);
            // wasmtime makes the code once for all that are the same, so each has its own memory.
            let memories = many(functions, r#"(memory (export "m$n") 1)"#);
            let lower =
                r#"(core func (canon lower (func $c "f") (memory (core memory $i "m$n"))))"#;
            format!(
                r#"(component
                    (component $c
                        (type $record' (record {record}))
                        (export $record "record" (type $record'))
                        (core module $m (memory (export "m") 1) (func (export "f") (param i32))
                            (func (export "r") (param i32 i32 i32 i32) (result i32) unreachable))
                        (core instance $i (instantiate $m))
                        (func $f (param "record" $record) (canon lift (core func $i "f")
                            (memory (core memory $i "m")) (realloc (core func $i "r"))))
                        (export "f" (func $f)))
                    (instance $c (instantiate $c))
                    (core module $m {memories})
                    (core instance $i (instantiate $m))
                    {})"#,
                many(functions, lower)
            )
        },
        too_many: 40,
        some: 4,
    },
    Greedy {
        what: "tables that start full",
        text: |tables| {
            let table = "(table 1048576 funcref (ref.func $f))";
            module(&format!("(func $f) {}", table.repeat(tables)))
        },
        too_many: 200,
        some: 20,
    },
    Greedy {
        what: "memories with something at both ends",
        text: |memories| {
            let memory = r#"(memory $m$n 245) (data (memory $m$n) (i32.const 0) "a")
                (data (memory $m$n) (i32.const 16000000) "a")"#;
            module(&many(memories, memory))
        },
        too_many: 60,
        some: 6,
    },
    Greedy {
        what: "calls with many values",
        text: |calls| {
            let (types, zeros) = (thousand(), "(i32.const 0) ".repeat(1_000));
            module(&format!(
                "(func $f (param {types}) (result {types}) {zeros} {})",
                "(call $f)".repeat(calls)
            ))
        },
        too_many: 1_500,
        some: 75,
    },
    Greedy {
        what: "functions with many parameters that can be called from outside",
        text: |functions| {
            module(&format!(
                "(type $t (func (param {}))) {} (elem declare func {})",
                thousand(),
                many(functions, "(func $f$n (type $t))"),
                many(functions, "$f$n ")
            ))
        },
        too_many: 15_000,
        some: 500,
    },
    Greedy {
        what: "functions of nothing",
        text: |functions| module(&"(func)".repeat(functions)),
        too_many: 300_000,
        some: 15_000,
    },
    Greedy {
        what: "types that differ",
        text: |types| {
            let digits = |n: usize| -> String {
                let digit = |digit: usize| if n >> digit & 1 == 1 { "i64 " } else { "i32 " };
                (0..18).map(digit).collect()
            };
            module(
                &(0..types)
                    .map(|n| format!("(type (func (param {})))", digits(n)))
                    .collect::<String>(),
            )
        },
        too_many: 200_000,
        some: 12_000,
    },
    Greedy {
        what: "data for a place that is computed",
        text: |segments| {
            let data = r#"(data (offset (i32.add (i32.const 0) (i32.const 0))) "a")"#;
            module(&format!("(memory 1) {}", data.repeat(segments)))
        },
        too_many: 60_000,
        some: 2_500,
    },
    Greedy {
        what: "a table that is filled by code",
        text: |elements| {
            module(&format!(
                "(func $f) (table 400000 funcref) (elem (i32.const 0) funcref {})",
                "(ref.func $f)".repeat(elements)
            ))
        },
        too_many: 400_000,
        some: 12_000,
    },
    Greedy {
        what: "a long function",
        text: |operators| {
            module(&format!(
                "(memory 1) (func (param i32) (result i32) (local.get 0) {})",
                "(memory.grow)".repeat(operators)
            ))
        },
        too_many: 60_000,
        some: 2_500,
    },
    Greedy {
        what: "blocks that give a value",
        text: |blocks| {
            let block =
                "(drop (if (result i32) (local.get 0) (then (i32.const 1)) (else (i32.const 2))))";
            module(&format!("(func (param i32) {})", block.repeat(blocks)))
        },
        too_many: 15_000,
        some: 3_000,
    },
    Greedy {
        what: "long names, twice in every level",
        text: |levels| {
            let name = "a".repeat(90_000);
            let innermost = format!(
                r#"(component $c (component $e) (instance $e (instantiate $e))
                    (instance (export "{name}" (instance $e))))"#
            );
            let component = (0..levels).fold(innermost, |inner, _| {
                let made = "(instance (instantiate $c))";
                format!("(component $c {inner} {made} {made})")
            });
            format!("(component {component} (instance (instantiate $c)))")
        },
        too_many: 13,
        some: 9,
    },
    Greedy {
        what: "branches, and variables that are used after them",
        text: |branches| {
            let add = "(local.set 0 (i32.add (local.get 0) (local.get $n)))";
            module(&format!(
                "(func (param i32) (local {}) {} {} {})",
                thousand(),
                many(
                    1_000,
                    "(local.set $n (i32.mul (local.get 0) (i32.const $n)))"
                ),
                "(if (local.get 0) (then))".repeat(branches),
                many(1_000, add)
            ))
        },
        too_many: 8_000,
        some: 1_000,
    },
    Greedy {
        what: "reads from memory",
        text: |reads| {
            let read = "(local.set 0 (i32.load (local.get 0)))";
            module(&format!(
                "(memory 1) (func (param i32) {})",
                read.repeat(reads)
            ))
        },
        too_many: 400_000,
        some: 30_000,
    },
    Greedy {
        what: "imports of core modules that are never made",
        text: |imports| {
            // A module can't have a million.
            let module = format!(
                "(core module {})",
                many(10_000, r#"(import "" "$n" (func))"#)
            );
            format!("(component {})", module.repeat(imports / 10_000))
        },
        too_many: 1_000_000,
        some: 100_000,
    },
];

/// Takes most of a minute in a debug build, and passes the estimate all the same.
pub(crate) fn slow() -> Vec<u8> {
    find("functions with many parameters that can be called from outside").component(4_000)
}

pub(crate) fn find(what: &str) -> Greedy {
    let mut all = ALL.into_iter();
    all.find(|greedy| greedy.what == what)
        .expect("there is one")
}
