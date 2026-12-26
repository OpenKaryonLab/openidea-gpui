use super::python::{Framework, parse_format};
use super::steps::*;
use core::prelude::v1::test;
use std::path::Path;

fn read(text: &str, path: &str) -> Vec<Definition> {
    definitions(text, Path::new(path))
}

fn sources(text: &str, path: &str) -> Vec<String> {
    read(text, path).into_iter().map(|d| d.source).collect()
}

fn step(text: &str) -> Step {
    feature_steps(&format!("Feature: f\n  Scenario: s\n    Given {text}\n")).remove(0)
}

fn applied(file: &str, mut edits: Vec<Insertion>) -> String {
    let mut out = file.to_owned();
    edits.sort_by_key(|i| std::cmp::Reverse(i.at));
    for i in edits {
        out.insert_str(i.at, &i.text);
    }
    out
}

const STEPS: &str = r#"import { createBdd } from "playwright-bdd";
const bdd = createBdd();
Given('an empty cart', async function () {});
When("I add {int} {string} to the cart", async (n: number, name: string) => {});
bdd.Then(/^the total is (\d+(?:\.\d+)?) EUR$/, async () => {});
Then<World>(`I see {word} item(s) in my basket/bag`, () => {});
When(`dynamic ${name}`, () => {});
const isGiven = (x) => x; isGiven('not a step');
"#;

const FEATURE: &str = r#"# language: en
@cart
Feature: Cart

  Background:
    Given an empty cart

  Scenario: Add one
    When I add 2 "apples" to the cart
    Then the total is 3.50 EUR
    And I see 1 item in my bag
      """
      Given not a step
      """

  Scenario Outline: Add several
    When I add <count> "<fruit>" to the cart
    * I see <count> items in my basket

    Examples:
      | count | fruit |
      | 3     | pears |
      | 4     | plums |
"#;

#[test]
fn every_step_finds_its_definition() {
    let defs = read(STEPS, "cart.steps.ts");
    let found: Vec<&str> = defs.iter().map(|d| d.source.as_str()).collect();
    let expected = [
        "an empty cart",
        "I add {int} {string} to the cart",
        r"^the total is (\d+(?:\.\d+)?) EUR$",
        "I see {word} item(s) in my basket/bag",
    ];
    assert_eq!(found, expected);
    assert_eq!(&STEPS[defs[0].from..defs[0].to], "'an empty cart'");
    let steps = feature_steps(FEATURE);
    let said: Vec<_> = steps.iter().map(|s| (s.keyword.as_str(), s.matched.as_str())).collect();
    assert_eq!(
        said[3..],
        [
            ("And", "I see 1 item in my bag"),
            ("When", "I add 3 \"pears\" to the cart"),
            ("*", "I see 3 items in my basket"),
        ]
    );
    assert_eq!(&FEATURE[steps[4].from..steps[4].to], "I add <count> \"<fruit>\" to the cart");
    let of: Vec<_> = steps.iter().map(|s| defs.iter().position(|d| d.matches(s)).unwrap()).collect();
    assert_eq!(of, [0, 1, 2, 3, 1, 3]);
    let keywords: Vec<_> = (0..steps.len()).map(|i| defining_keyword(&steps, i)).collect();
    assert_eq!(keywords, ["Given", "When", "Then", "Then", "When", "When"]);
}

#[test]
fn cucumber_expressions_match_whole_steps() {
    for (source, text, matches) in [
        ("I add {int} {string} to the cart", "I add 12 \"big apples\" to the cart", true),
        ("I add {int} {string} to the cart", "I add many \"apples\" to the cart", false),
        ("I have {float} cucumber(s)", "I have 1.5 cucumbers", true),
        ("I have {float} cucumber(s)", "I have 1 cucumber", true),
        ("my belly/stomach hurts", "my stomach hurts", true),
        ("my belly/stomach hurts", "my belly/stomach hurts", false),
        ("a {color} ball", "a red ball", true),
        (r"it costs \(about\) {int}$", "it costs (about) 5$", true),
        ("a {} thing", "a very odd thing", true),
        ("an empty cart", "an empty cart today", false),
    ] {
        assert_eq!(expression(source).unwrap().is_match(text).unwrap(), matches, "{source} / {text}");
    }
    assert!(expression("broken {int").is_none());
}

#[test]
fn examples_cells_keep_their_escapes() {
    let outline = |step: &str, rows: &[&str]| {
        let text = format!("Feature: f\n  Scenario Outline: o\n    When {step}\n    Examples:\n{}", rows.join("\n"));
        feature_steps(&text).remove(0).matched
    };
    assert_eq!(
        outline("I pipe <c> into <n> files", &["| c | n |", r"| ls \| wc | 3 |"]),
        "I pipe ls | wc into 3 files"
    );
    assert_eq!(outline("I open <dir> as <user>", &["| dir | user |", r"| C:\\ | root |"]), r"I open C:\ as root");
    assert_eq!(outline("I see <a|b>", &[r"| a\|b |", "| 1 |"]), "I see 1");
    assert_eq!(outline("I type <text>", &["| text |", r"| a \||"]), "I type a |");
    assert_eq!(outline("I match <re>", &["| re |", r"| \d+\n |"]), r"I match \d+\n");
    assert_eq!(outline("I see <a>-<b>-<c>", &["| a | b | c |", "| 1 | | 3"]), "I see 1--3");
}

#[test]
fn commented_definitions_are_skipped() {
    let text = "// Given('an old step', () => {});\nGiven('a step', () => {}); // Given('a trailing one', fn)\n\
                /* When('a block', () => {}); */ When('after a block', () => {});\n/**\n * Then('a doc', () => {});\n */\n\
                Then('last', () => {});";
    assert_eq!(sources(text, "a.ts"), ["a step", "after a block", "last"]);
    let jvm = "// @Given(\"old\")\n/* @When(\"older\") */\n@Given(\"an http://shop page\") // see @Then(\"x\")\n";
    assert_eq!(sources(jvm, "S.java"), ["an http://shop page"]);
    assert_eq!(sources(jvm, "S.kt"), ["an http://shop page"]);
}

#[test]
fn what_only_looks_like_a_comment_hides_no_definition() {
    for text in [
        "const glob = 'src/**/*.ts', url = \"http://x\"; Given('a', f); /* c */",
        r"const s = 'it\'s /*'; Given('a', f); /* c */",
        "const s = `/* ${on ? `// ${x}` : { a: '/*' }.a} /*`; Given('a', f); /* c */",
        r"const re = /[/*]\/*/; f(/^\/*/); Given('a', f); /* c */",
        r"const re = () => { return /\/*/; }; Given('a', f); /* c */",
        r"const re = () => /\/*/; Given('a', f); /* c */",
        "const re = b + /`/.source;\nGiven('a', f); // Given('old', f)\nconst s = ``;",
        "const el = <a>src/* http://x</a>; Given('a', f); /* c */",
        "const el = <p>Don't</p>;\nGiven('a', f); /* it's */",
    ] {
        assert_eq!(sources(text, "a.tsx"), ["a"], "{text}");
    }
    let java = "String s = \"\"\"\n  /* \" \\\"\"\" /*\n  \"\"\"; char q = '\"'; @Given(\"a\") /* c */";
    assert_eq!(sources(java, "S.java"), ["a"]);
    let raw = "val p = \"\"\"C:\\\"\"\"\n// @Given(\"old\")\n@Given(\"a\") /* c */ val q = \"\"\"/*\"\"\"";
    assert_eq!(sources(raw, "S.kt"), ["a"]);
}

#[test]
fn patterns_joined_and_in_text_blocks_are_read_whole() {
    let text = "@Given(\"^I have (\\\\d+) \" + // how many\n    \"items$\")\npublic void items(int n) {}";
    let joined = &read(text, "S.java")[0];
    assert_eq!(joined.source, r"^I have (\d+) items$");
    assert!(joined.matches(&step("I have 3 items")) && !joined.matches(&step("I have 3 apples")));
    let constant = &read("@Given(\"I have \" + Text.COUNT + \" items\")", "S.java")[0];
    assert_eq!(constant.source, "I have \u{2026} items");
    assert!(constant.matches(&step("I have 3 items")) && !constant.matches(&step("I have 3 apples")));
    let block = "@Given(\"\"\"\n        I have {int} \\\n        items\"\"\")\npublic void f() {}";
    assert_eq!(sources(block, "S.java"), ["I have {int} items"]);
    assert_eq!(sources("@Given(\"\"\"say \"hi\"\"\"\")", "S.kt"), ["say \"hi\""]);
    assert!(sources("@Given(\"\"\"I pay $AMOUNT\"\"\")", "S.kt").is_empty());
}

#[test]
fn a_look_around_in_a_pattern_is_understood() {
    let definition = &read(r"Given(/^I am (?!not)\w+$/i, f);", "a.js")[0];
    assert!(definition.matches(&step("I AM here")) && !definition.matches(&step("I am nothing")));
}

#[test]
fn features_are_read_in_their_language() {
    let text = "# language: ru\nФункция: Корзина\n  Структура сценария: x\n    Допустим корзина пуста\n    \
                Когда я добавляю <n> яблок\n    И жду\n    Примеры:\n      | n |\n      | 2 |\n";
    let steps = feature_steps(text);
    let said: Vec<_> = steps.iter().map(|s| (s.keyword.as_str(), s.matched.as_str())).collect();
    assert_eq!(said, [("Допустим", "корзина пуста"), ("Когда", "я добавляю 2 яблок"), ("И", "жду")]);
    assert_eq!(&text[steps[0].from..steps[0].to], "корзина пуста");
    assert_eq!(defining_keyword(&steps, 2), "When");
    assert_eq!(feature_steps("# language: xx\nFeature: f\n  Scenario: s\n    Given a\n").len(), 1);
}

#[test]
fn a_snippet_matches_the_step_it_was_made_for() {
    let text = "I add 3 \"red apples\" for 2.5 EUR (each) to cart/basket";
    let js = snippet("When", text, Style::Cucumber);
    assert!(js.text.starts_with(
        r"When('I add {int} {string} for {float} EUR \\(each\\) to cart\\/basket', async function (int, string, float) {"
    ));
    assert_eq!(js.text.lines().nth(js.body), Some("  return 'pending';"));
    assert!(read(&js.text, "a.js")[0].matches(&step(text)));
    let bdd = snippet("Then", "I see 2 of 3 items", Style::PlaywrightBdd).text;
    assert!(bdd.starts_with("Then('I see {int} of {int} items', async ({}, int, int2) => {\n  // Write"), "{bdd}");
    let numbers = snippet("Given", "item2 costs 4 and 5 with 'it'", Style::Cucumber).text;
    assert!(
        numbers.starts_with("Given('item2 costs {int} and {int} with {string}', async function (int, int2, string) {")
    );
    let kotlin = snippet("Given", "a $5 coupon", Style::Kotlin).text;
    assert!(kotlin.starts_with("    @Given(\"a \\${int} coupon\")\n    fun aCoupon(int1: Int) {"), "{kotlin}");
}

#[test]
fn a_java_definition_goes_into_the_class_with_its_import() {
    let file = "package shop;\n\nimport io.cucumber.java.en.Given;\n\npublic class CartSteps {\n    \
                @Given(\"an empty cart\")\n    public void emptyCart() {}\n}\n";
    let made = snippet("When", "I pay 12 \"EUR\" (net)", Style::Java);
    let (edits, line, cols) = insertions(file, "When", &made, Style::Java);
    let out = applied(file, edits);
    assert!(out.contains("en.Given;\nimport io.cucumber.java.en.When;\n"), "{out}");
    assert!(out.contains("    public void i_pay_net(Integer int1, String string) {"), "{out}");
    assert!(out.ends_with("        throw new io.cucumber.java.PendingException();\n    }\n}\n"), "{out}");
    let body = out.lines().nth(line as usize).unwrap();
    assert_eq!(&body[cols.start as usize..cols.end as usize], "throw new io.cucumber.java.PendingException();");
}

#[test]
fn behave_patterns_follow_the_matcher_in_effect() {
    let text = "from behave import given, then\n\n# @given(\"old\")\n@given(u\"a cart with {count:d} items\")\ndef a(c): ...\n\n\
                @then('the total is {amount:f} {currency}')\ndef b(c): ...\n\nuse_step_matcher(\"re\")\n\n\
                @when(r'^I remove (?P<count>\\d+) items?$')\ndef c(c): ...\n\n@step(\"\"\"I check out\"\"\")\ndef d(c): ...\n";
    let defs = read(text, "cart_steps.py");
    let found: Vec<&str> = defs.iter().map(|d| d.source.as_str()).collect();
    assert_eq!(
        found,
        [
            "a cart with {count:d} items",
            "the total is {amount:f} {currency}",
            r"^I remove (?P<count>\d+) items?$",
            "I check out",
        ]
    );
    assert_eq!(&text[defs[0].from..defs[0].to], "u\"a cart with {count:d} items\"");
    for (nth, said, matches) in [
        (0, "a cart with 3 items", true),
        (0, "a cart with three items", false),
        (1, "the total is 3.50 EUR", true),
        (2, "I remove 2 items", true),
        (2, "I remove all items", false),
        (3, "I check out", true),
    ] {
        assert_eq!(defs[nth].matches(&step(said)), matches, "{said}");
    }
}

#[test]
fn parse_fields_of_unknown_types_match_any_text() {
    let matches = |format: &str, text: &str| parse_format(format).unwrap().is_match(text).unwrap();
    assert!(matches("a {color:Word} box", "a red box"));
    assert!(matches("due {at:%Y-%m-%d}", "due 2026-01-20"));
    for spec in ["d", "5d", "05d", "+d", ">5d", "_>4d", ",d", ".3d"] {
        let format = format!("{{n:{spec}}} items");
        assert!(matches(&format, "12 items") && !matches(&format, "some items"), "{spec}");
    }
}

#[test]
fn python_definitions_are_written_with_their_import() {
    let file = "from behave import given, then\n\n@given('a')\ndef step_impl(context):\n    pass\n";
    let style = style_of(Path::new("cart_steps.py"), file);
    assert_eq!(style, Style::Python(Framework::Behave));
    let made = snippet("When", "I pay {gift} 'now'", style);
    let expected = "@when('I pay {{gift}} \\'now\\'')\ndef step_impl(context):\n    \
                    raise NotImplementedError('STEP: When I pay {gift} \\'now\\'')\n";
    assert_eq!(made.text, expected);
    let (edits, line, _) = insertions(file, "When", &made, style);
    let out = applied(file, edits);
    assert!(out.starts_with("from behave import given, then, when\n"), "{out}");
    assert!(out.ends_with(&format!("    pass\n\n\n{expected}")), "{out}");
    assert!(out.lines().nth(line as usize).unwrap().starts_with("    raise NotImplementedError"));
    assert!(read(&out, "s.py")[1].matches(&step("I pay {gift} 'now'")));

    let file = "from pytest_bdd import given, parsers\n\n@given(parsers.parse(\"I have {n:d} cucumbers\"), x=1)\ndef a(): ...\n\
                @given(\"{count} left\")\ndef b(): ...\n";
    let style = style_of(Path::new("test_cart.py"), file);
    assert_eq!(style, Style::Python(Framework::PytestBdd));
    let defs = read(file, "test_cart.py");
    assert!(defs[0].matches(&step("I have 12 cucumbers")));
    assert!(defs[1].matches(&step("{count} left")) && !defs[1].matches(&step("5 left")), "a plain string is exact");
}
