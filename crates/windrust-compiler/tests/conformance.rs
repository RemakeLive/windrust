#![allow(missing_docs)]

use std::collections::BTreeMap;

use serde::Deserialize;
use windrust_compiler::{CandidateInput, Compiler, CompilerConfig, SourceInput};
use windrust_css_ir::{BrowserTarget, CssSerializationMode};
use windrust_extractor::{extract_for_framework, Framework};
use windrust_scanner::ExtractionMode;
use windrust_span::SourceId;
use windrust_theme::ThemeBuilder;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    sources: Vec<FixtureSource>,
    expected_css: String,
    expected_diagnostics: Vec<FixtureDiagnostic>,
    #[serde(default)]
    breakpoints: BTreeMap<String, String>,
    browser_target: Option<String>,
    scope: Option<String>,
    serialization: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureSource {
    id: String,
    content: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FixtureDiagnostic {
    code: String,
    source: String,
    start: u32,
    end: u32,
    severity: Option<String>,
}

fn run_fixture(input: &str) {
    let fixture: Fixture = serde_json::from_str(input).expect("fixture is valid JSON");
    let mut builder = ThemeBuilder::new();
    for (name, value) in &fixture.breakpoints {
        builder = builder.breakpoint(name, value);
    }
    let mut config = CompilerConfig::new().with_theme(builder.build());
    if let Some(target) = &fixture.browser_target {
        config =
            config.with_browser_target(BrowserTarget::parse(target).expect("known browser target"));
    }
    if let Some(scope) = &fixture.scope {
        config = config.with_scope(scope);
    }
    if let Some(serialization) = &fixture.serialization {
        config = config.with_serialization_mode(match serialization.as_str() {
            "pretty" => CssSerializationMode::Pretty,
            "minified" => CssSerializationMode::Minified,
            _ => panic!("unknown serialization mode: {serialization}"),
        });
    }
    let mut compiler = Compiler::new(config);
    for source in fixture.sources {
        // Mirror host dispatch (CLI, WASM, N-API): template sources are
        // extracted with the framework extractor and handed to the compiler
        // as validated candidates, so raw-text elements such as legacy
        // <style> blocks never become candidates. Extensionless sources are
        // bare candidate lists and keep the compiler's text scanner.
        let extension = std::path::Path::new(&source.id)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        let framework = match extension.as_deref() {
            Some("vue") => Some(Framework::Vue),
            Some("svelte") => Some(Framework::Svelte),
            Some("astro") => Some(Framework::Astro),
            Some("html") | Some("htm") => Some(Framework::Html),
            _ => None,
        };
        match framework {
            Some(framework) => {
                let candidates = extract_for_framework(&source.content, framework)
                    .expect("fixture source extracts")
                    .into_iter()
                    .map(|candidate| {
                        CandidateInput::new(candidate.raw(), candidate.span())
                            .with_extraction_mode(ExtractionMode::Static)
                            .with_html_attribute(candidate.needs_html_attribute_decoding())
                    })
                    .collect::<Vec<_>>();
                compiler
                    .update_source_with_candidates(
                        SourceInput::new(SourceId::new(source.id), source.content),
                        candidates,
                    )
                    .expect("fixture source is valid");
            }
            None => {
                compiler
                    .update_source(SourceInput::new(SourceId::new(source.id), source.content))
                    .expect("fixture source is valid");
            }
        }
    }

    let output = compiler.build();
    assert_eq!(output.css(), fixture.expected_css);

    let diagnostics = output
        .diagnostics()
        .iter()
        .enumerate()
        .map(|(index, diagnostic)| FixtureDiagnostic {
            code: diagnostic.code().as_str().to_owned(),
            source: diagnostic.source().expect("fixture diagnostic has source").as_str().to_owned(),
            start: diagnostic.span().expect("fixture diagnostic has span").start(),
            end: diagnostic.span().expect("fixture diagnostic has span").end(),
            severity: fixture
                .expected_diagnostics
                .get(index)
                .and_then(|expected| expected.severity.as_ref())
                .map(|_| format!("{:?}", diagnostic.severity()).to_lowercase()),
        })
        .collect::<Vec<_>>();
    assert_eq!(diagnostics, fixture.expected_diagnostics);
}

#[test]
fn inline_fixture_supports_scoped_pretty_legacy_warnings() {
    run_fixture(
        r#"{
        "sources":[{"id":"input","content":"w-[1dvh]"}],
        "expected_css":".host .w-\\[1dvh\\] {\n  width: 1dvh;\n}",
        "expected_diagnostics":[{"code":"browser.unsupported-feature","source":"input","start":0,"end":8,"severity":"warning"}],
        "browser_target":"legacy",
        "scope":".host",
        "serialization":"pretty"
    }"#,
    );
}

#[test]
fn fixture_schema_rejects_unknown_fields() {
    let source = r#"{"sources":[],"expected_css":"","expected_diagnostics":[],"typo":true}"#;
    assert!(serde_json::from_str::<Fixture>(source).is_err());
}

#[test]
fn basic_utility_fixture() {
    run_fixture(include_str!("fixtures/basic.json"));
}

#[test]
fn variant_and_arbitrary_value_fixture() {
    run_fixture(include_str!("fixtures/variants.json"));
}

#[test]
fn duplicate_occurrences_fixture() {
    run_fixture(include_str!("fixtures/duplicates.json"));
}

#[test]
fn diagnostic_fixture() {
    run_fixture(include_str!("fixtures/diagnostics.json"));
}

#[test]
fn leading_digit_escaping_fixture() {
    run_fixture(include_str!("fixtures/escaping.json"));
}

#[test]
fn vanilla_shadow_document_fixture() {
    run_fixture(include_str!("fixtures/vanilla-shadow.json"));
}

#[test]
fn incremental_sources_match_clean_builds_and_use_replaced_configuration() {
    let a = SourceId::new("a");
    let b = SourceId::new("b");
    let config = CompilerConfig::new()
        .with_scope(".host")
        .with_serialization_mode(CssSerializationMode::Pretty);
    let mut incremental = Compiler::new(CompilerConfig::new());
    incremental.update_source(SourceInput::new(a.clone(), "p-2")).unwrap();
    incremental.update_source(SourceInput::new(b.clone(), "p-8")).unwrap();
    assert!(incremental.build().css().contains(".p-2"));
    incremental.update_source(SourceInput::new(a, "p-4")).unwrap();
    incremental.replace_config(config.clone());
    let output = incremental.build();
    assert!(output.css().contains(".host .p-4 {\n  padding: 1rem;\n}"));
    assert!(!output.css().contains(".p-2"));

    let mut clean = Compiler::new(config);
    clean.update_source(SourceInput::new(b.clone(), "p-8")).unwrap();
    clean.update_source(SourceInput::new(SourceId::new("a"), "p-4")).unwrap();
    assert_eq!(output.css(), clean.build().css());
    assert!(incremental.remove_source(&b));
    assert!(!incremental.build().css().contains(".p-8"));
}

#[test]
fn native_palette_compiles_every_named_shade() {
    let mut classes = Vec::new();
    let mut expected = Vec::new();
    for &(key, value) in windrust_theme::CLASSIC_COLOR_TOKENS {
        for (utility, property) in [
            ("bg", "background-color"),
            ("text", "color"),
            ("border", "border-color"),
            ("fill", "fill"),
            ("stroke", "stroke"),
            ("caret", "caret-color"),
        ] {
            let class = format!("{utility}-{key}");
            expected.push(format!(".{class}{{{property}:{value};}}"));
            classes.push(class);
        }
    }
    let mut compiler = Compiler::new(CompilerConfig::new());
    compiler
        .update_source(SourceInput::new(SourceId::new("palette"), classes.join(" ")))
        .expect("colors are valid candidates");
    let output = compiler.build();
    assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
    for rule in expected {
        assert!(output.css().contains(&rule), "missing rule: {rule}");
    }
}

#[test]
fn native_preset_covers_common_layout_tokens_and_responsive_colors() {
    let mut compiler = Compiler::new(CompilerConfig::new());
    compiler
        .update_source(SourceInput::new(
            SourceId::new("layout"),
            "p-5 gap-7 rounded-3xl rounded-4xl lg:bg-zinc-950 hover:bg-pink-600",
        ))
        .expect("layout candidates are valid");
    let output = compiler.build();
    assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
    for rule in [
        ".p-5{padding:calc(var(--spacing, 0.25rem) * 5);}",
        ".gap-7{gap:calc(var(--spacing, 0.25rem) * 7);}",
        ".rounded-3xl{border-radius:1.5rem;}",
        ".rounded-4xl{border-radius:2rem;}",
        "@media (min-width: 1024px)",
        "background-color:#09090b;",
        "background-color:#db2777;",
    ] {
        assert!(output.css().contains(rule), "missing {rule}: {}", output.css());
    }
}
