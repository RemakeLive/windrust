//! Benchmark workloads for extraction, compilation, composition and class merging.

use std::{fmt::Write as _, hint::black_box, path::PathBuf, time::Instant};

use windrust_compiler::{Compiler, CompilerConfig, ExplainRequest, SourceInput};
use windrust_extractor::{extract_for_framework, Framework};
use windrust_merge::merge_classes;
use windrust_scanner::scan_checked;
use windrust_span::{SourceId, Span};
use windrust_stylesheet::{transform_stylesheet, StylesheetInput};
use windrust_swc::{extract as extract_swc, SourceKind};
use windrust_syntax::parse;

#[path = "foundation/cascade_cases.rs"]
mod cascade_cases;

const SAMPLE_COUNT: u32 = 9;
const NANOSECONDS_PER_SECOND: f64 = 1_000_000_000.0;

struct Report {
    summary: String,
    samples: String,
}

impl Report {
    fn new() -> Self {
        Self {
            summary: "case\titerations\tsamples\tmedian_ns\tvariance_ns2\n".to_owned(),
            samples: "case\tsample\tns_per_iteration\n".to_owned(),
        }
    }

    fn measure(&mut self, name: &str, iterations: u32, mut operation: impl FnMut(u32)) {
        // Run one full batch before collecting samples. Fixture construction
        // happens outside these batches unless the workload measures startup.
        for index in 0..iterations {
            operation(index);
        }

        let mut timings = [0.0; SAMPLE_COUNT as usize];
        for (sample, elapsed) in timings.iter_mut().enumerate() {
            let started = Instant::now();
            for index in 0..iterations {
                operation(index);
            }
            *elapsed =
                started.elapsed().as_secs_f64() * NANOSECONDS_PER_SECOND / f64::from(iterations);
            writeln!(self.samples, "{name}\t{}\t{elapsed:.2}", sample + 1)
                .expect("writing to a String succeeds");
        }
        let mean = timings.iter().sum::<f64>() / f64::from(SAMPLE_COUNT);
        let variance = timings.iter().map(|sample| (sample - mean).powi(2)).sum::<f64>()
            / f64::from(SAMPLE_COUNT - 1);
        timings.sort_by(f64::total_cmp);
        let median = timings[timings.len() / 2];
        writeln!(self.summary, "{name}\t{iterations}\t{SAMPLE_COUNT}\t{median:.2}\t{variance:.2}")
            .expect("writing to a String succeeds");
    }

    fn finish(self) {
        print!("{}", self.summary);
        if let Some(directory) = std::env::var_os("WINDRUST_BENCH_REPORT_DIR") {
            let directory = PathBuf::from(directory);
            std::fs::create_dir_all(&directory).expect("benchmark report directory can be created");
            std::fs::write(directory.join("summary.tsv"), self.summary)
                .expect("summary is written");
            std::fs::write(directory.join("samples.tsv"), self.samples)
                .expect("samples are written");
        }
    }
}

fn main() {
    let mut report = Report::new();
    benchmark_scan_and_extraction(&mut report);
    benchmark_compiler(&mut report);
    benchmark_introspection(&mut report);
    benchmark_stylesheet(&mut report);
    benchmark_merge(&mut report);
    cascade_cases::measure(&mut report);
    report.finish();
}

fn benchmark_scan_and_extraction(report: &mut Report) {
    report.measure("span-construction", 20_000, |index| {
        let span = Span::new(black_box(index), black_box(index + 12)).expect("span is ordered");
        black_box(span.len());
    });

    let html = r#"<div class="flex gap-4 p-4 hover:bg-red-500/50 md:grid ring ring-offset-2 shadow-md cq-md:p-2"></div>"#;
    report.measure("scan-and-parse", 1_000, |_| {
        for token in scan_checked(black_box(html)).expect("fixture fits") {
            black_box(parse(black_box(token.raw())).is_ok());
        }
    });

    let compound = [
        "text-underline-offset-4",
        "outline-offset-2",
        "ring-offset-red-500",
        "inset-shadow-sm",
        "line-clamp-3",
        "p-4",
        "flex",
    ];
    report.measure("parse-compound-families", 10_000, |index| {
        black_box(parse(black_box(compound[index as usize % compound.len()])).is_ok());
    });

    let large_html = (0..2_000)
        .map(|index| {
            format!(
                "<!-- comment-{index} class=\"ignored-{index}\" --> <div class=\"flex p-{index}\" data-id=\"{index}\"></div>"
            )
        })
        .collect::<String>();
    report.measure("html-extraction-2000-attributes", 10, |_| {
        black_box(
            extract_for_framework(black_box(&large_html), Framework::Html)
                .expect("HTML fixture fits"),
        );
    });

    let vue = r#"
<script lang="ts" setup>
const layout = 'flex gap-4';
const tabClass = (active: boolean) => active ? 'bg-red-500' : 'bg-transparent';
</script>
<template><button :class="[layout, tabClass(active)]" /></template>
"#;
    report.measure("vue-binding-extraction", 100, |_| {
        black_box(extract_for_framework(black_box(vue), Framework::Vue).expect("Vue fixture fits"));
    });

    let bindings = "<div :class=\"state.selected\"></div>".repeat(32);
    let repeated = format!(
        r#"<script setup lang="ts">import {{ reactive }} from 'vue'; const state = reactive({{selected:'p-4'}}); const other = cn('flex');</script><template>{bindings}</template>"#
    );
    report.measure("vue-setup-32-bindings", 20, |_| {
        black_box(
            extract_for_framework(black_box(&repeated), Framework::Vue).expect("Vue fixture fits"),
        );
    });

    let jsx = r#"
        export const Card = ({ active }) => (
            <article className={clsx("flex", active && "p-4", `text-${tone}`)} />
        );
    "#;
    report.measure("swc-jsx-extraction", 100, |_| {
        black_box(extract_swc(black_box(jsx), SourceKind::Jsx).expect("fixture is valid JSX"));
    });
}

fn benchmark_compiler(report: &mut Report) {
    let mut builder = windrust_theme::ThemeBuilder::empty();
    for i in 0..16_384 {
        builder = builder.breakpoint(format!("bp-{i}"), format!("{i}px"));
    }
    let theme = builder.build();
    report.measure("breakpoint-lookup-16384", 1000, |_| {
        black_box(theme.resolved_breakpoint_width(black_box("bp-16383")));
    });
    let overlay = windrust_theme::ThemeBuilder::empty().breakpoint("md", "50rem").build();
    let mut base = windrust_theme::Theme::default();
    report.measure("theme-overlay", 100, |_| {
        base.extend(black_box(&overlay));
        black_box(&base);
    });
    let source_id = SourceId::new("src/app.html");
    let source = r#"<main class="flex gap-4 p-4 hover:bg-red-500/50 md:grid ring ring-offset-2 shadow-md cq-md:p-2"></main>"#;
    report.measure("cold-tiny-build", 20, |_| {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(source_id.clone(), black_box(source)))
            .expect("fixture source is valid");
        black_box(compiler.build());
    });

    let mut compiler = Compiler::new(CompilerConfig::new());
    report.measure("class-list-preview", 50, |_| {
        let classes =
            "flex gap-4 p-4 hover:bg-red-500/50 md:grid ring ring-offset-2 shadow-md cq-md:p-2";
        black_box(compiler.preview_class_list(black_box(classes)).expect("class list fits"));
    });
    for index in 0..64 {
        let shared = format!(
            r#"<div class="flex gap-4 p-4 hover:bg-red-500/50 md:grid w-[{index}px]"></div>"#
        );
        let large_file = shared.repeat(64);
        compiler
            .update_source(SourceInput::new(
                SourceId::new(format!("src/page-{index}.html")),
                large_file,
            ))
            .expect("project fixture source is valid");
    }
    compiler
        .update_source(SourceInput::new(source_id.clone(), source))
        .expect("fixture source is valid");
    black_box(compiler.build());

    let edited = source.replace("p-4 ", "p-8 ");
    let mut use_edit = true;
    report.measure("single-class-edit-in-65-file-project", 12, |_| {
        let content = if use_edit { &edited } else { source };
        use_edit = !use_edit;
        compiler
            .update_source(SourceInput::new(source_id.clone(), black_box(content)))
            .expect("edited fixture source is valid");
        black_box(compiler.build());
    });

    report.measure("no-op-rebuild-in-65-file-project", 12, |_| {
        black_box(compiler.build());
    });

    let mut repeated_diagnostics = Compiler::new(CompilerConfig::new());
    repeated_diagnostics
        .update_source(SourceInput::new(
            SourceId::new("src/repeated-errors.html"),
            "unknown-variant:p-4 ".repeat(20_000),
        ))
        .expect("diagnostic fixture is valid source");
    assert_eq!(repeated_diagnostics.build_diagnostics().len(), 20_000);
    report.measure("repeated-semantic-diagnostics-20000", 10, |_| {
        black_box(repeated_diagnostics.build_diagnostics());
    });

    let mut editor = Compiler::new(CompilerConfig::new());
    let document = (0..1_000)
        .map(|index| format!(r#"<div class="w-[{index}px] gap-4 md:grid"></div>"#))
        .collect::<String>();
    editor
        .update_source(SourceInput::new(SourceId::new("src/editor.html"), document))
        .expect("editor fixture is valid");
    black_box(editor.build());
    report.measure("editor-document-full-output", 25, |_| {
        black_box(editor.build());
    });
    report.measure("editor-document-diagnostics-only", 25, |_| {
        black_box(editor.build_diagnostics());
    });
}

fn benchmark_introspection(report: &mut Report) {
    let compiler = Compiler::new(CompilerConfig::new());
    let candidates = [
        "hover:bg-red-500/50!",
        "w-[calc(100%_-_2rem)]",
        "[@supports(display:grid)]:grid",
        "[content-visibility:auto]",
    ];
    report.measure("explain-and-resolve", 80, |index| {
        black_box(compiler.explain(ExplainRequest::new(black_box(
            candidates[index as usize % candidates.len()],
        ))));
    });
}

fn benchmark_stylesheet(report: &mut Report) {
    let large_no_apply =
        (0..10_000).map(|index| format!(".plain-{index} {{ color: red; }}")).collect::<String>();
    let mut compiler = Compiler::new(CompilerConfig::new());
    report.measure("stylesheet-no-apply-10000-rules", 3, |_| {
        black_box(transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("no-apply.css"), black_box(large_no_apply.as_str())),
        ));
    });

    for (count, iterations) in [(100, 5), (1_000, 2), (10_000, 1)] {
        let source = (0..count)
            .map(|index| format!(".button-{index} {{ @apply flex p-4 hover:bg-red-500; }}"))
            .collect::<String>();
        let mut compiler = Compiler::new(CompilerConfig::new());
        report.measure(&format!("stylesheet-apply-{count}-rules"), iterations, |_| {
            black_box(transform_stylesheet(
                &mut compiler,
                StylesheetInput::new(SourceId::new("bench.css"), black_box(source.as_str())),
            ));
        });
    }

    let repeated = (0..10_000)
        .map(|index| format!(".repeat-{index} {{ @apply flex p-4; }}"))
        .collect::<String>();
    let mut compiler = Compiler::new(CompilerConfig::new());
    report.measure("stylesheet-repeated-apply-10000-rules", 1, |_| {
        black_box(transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("repeated.css"), black_box(repeated.as_str())),
        ));
    });
}

fn benchmark_merge(report: &mut Report) {
    let config = CompilerConfig::new();
    let classes =
        "bg-linear-to-r from-red-500 to-blue-500 from-green-500 outline-solid outline-dashed p-2 p-4 "
            .repeat(16);
    report.measure("merge-128-classes", 3, |_| {
        black_box(merge_classes(black_box(&classes), config.theme(), config.utilities()));
    });
}
