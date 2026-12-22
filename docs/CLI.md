# CLI reference

Install the native `windrust` binary as described in [Get started](./GETTING_STARTED.md).
Use `windrust --help` to list commands and `windrust help watch` or
`windrust watch -h` for one command. Every command accepts `--help` and `-h`.
Use `windrust --version` or `windrust -V` to print the installed version.

All six commands accept `--config PATH` for a declarative JSON or CSS
[configuration](./CONFIGURATION.md). Pass it explicitly, even when the file is named
`windrust.json`. With no flag, the CLI starts from the built-in defaults.

## Build

```text
windrust build [OPTIONS] [INPUT...]
```

Supply at least one input or `--stylesheet`. Each path can be a file or directory.
An existing input path or a build flag can select `build` implicitly, so
`windrust src` builds an existing `src` directory. Use `windrust build PATH`
or `windrust --input PATH` to treat an arbitrary word as a path explicitly.

```bash
windrust build --pretty --stats index.html
mkdir -p dist
windrust build --config windrust.json -i src --stylesheet styles/app.css -o dist/site.css
```

| Option | Effect |
| --- | --- |
| `-i PATH`, `--input PATH` | Add an input. Repeat or combine with positional paths. |
| `--stylesheet PATH` | Add authored CSS, including [`@apply` recipes](./APPLY.md). Repeat for more paths. A directory contributes only CSS files. |
| `--project-root DIR` | Restrict stylesheet directive targets to this existing directory. |
| `-o PATH`, `--output PATH` | Write CSS to a file. Create its parent directory first. Defaults to stdout. |
| `--config PATH` | Load theme, registries, preset, browser target and formatting preferences. |
| `--pretty` | Request readable CSS. |
| `--minify` | Request compact CSS, the built-in default. |
| `--stats` | Print scan, cache and rule counts to stderr. |

Choose at most one formatting flag. Either overrides the configured output mode.
Build diagnostics go to stderr. Errors prevent the CLI from replacing an existing
output file. Prefer `-o` when keeping the last good build matters, as shell redirection
can truncate a file before the command runs.

### Input discovery

Directory scans recurse into supported files. Extensions are case-insensitive.

| Input | Extensions |
| --- | --- |
| Markup and components | `.html`, `.htm`, `.vue`, `.svelte`, `.astro` |
| JavaScript and JSX | `.js`, `.mjs`, `.cjs`, `.jsx`, `.mjsx`, `.cjsx` |
| TypeScript and TSX | `.ts`, `.mts`, `.cts`, `.tsx`, `.mtsx`, `.ctsx` |
| Authored stylesheets | `.css` |

The CLI skips the output file and nested directories named `.git`, `node_modules`,
`target`, `dist`, `build`, `coverage`, `.next`, `.nuxt` or `.svelte-kit`. Unsupported
extensions are skipped during traversal and rejected when supplied as explicit files.
Explicit symbolic links are resolved to their target file or directory; the target
file's extension controls extraction. Directory traversal does not follow discovered
links and warns when it skips a link with a supported source extension.
Use UTF-8 files up to 64 MiB each. Config files have a separate 1 MiB limit.

CSS found through ordinary inputs is also transformed. Keep CSS configuration outside
scanned directories to avoid treating it as authored CSS. The CLI combines authored
styles before generated utilities.

### Stylesheet dependencies

```bash
windrust build --project-root . --stylesheet styles/app.css
```

The CLI resolves relative `@source`, `@plugin` and `@reference` paths from the
stylesheet that declares them. By default these paths can reach sibling projects.
With `--project-root`, the CLI checks resolved paths, including symlink targets and
nested references, against the root. This option leaves explicit command-line paths
under your control and does not change the working directory.

## Watch

```text
windrust watch [OPTIONS] [INPUT...]
```

```bash
windrust watch --config windrust.json --stats -o dist/site.css src
windrust watch --once --pretty index.html
```

Watch accepts all build options and two additional flags.

| Option | Effect |
| --- | --- |
| `--once` | Perform the initial build and exit before starting the file watcher. |
| `--interval-ms N` | Set the watcher polling interval in milliseconds. Defaults to 250, minimum 1. |

Watch processes filesystem events, including deletions and renames. It tracks the
configuration file and stylesheet dependencies. After a successful build, a bad edit
can leave the previous CSS in place until you fix the reported error. Check stderr
if the output stops changing. Use Ctrl+C to stop watching.

## Explain and validate

```text
windrust explain [OPTIONS] CANDIDATE
windrust validate [OPTIONS] CANDIDATE
```

`explain` shows normalization, generated CSS when available, diagnostics and
provenance. `validate` checks one candidate and reports validity and diagnostics.
Quote candidates containing shell metacharacters. Negative utilities are accepted
as operands.

```bash
windrust explain 'hover:bg-red-500'
windrust explain -mt-4 --json
windrust validate --config windrust.json 'md:grid'
windrust explain p-4 --compatibility custom:vendor.v2 --json
```

Both commands accept `--config PATH`, `--json` for the full report on stdout,
and `--compatibility LABEL`. The label defaults to the configured preset and only
affects reporting. Change the preset in your configuration to select a theme baseline.

| Label | Also accepted |
| --- | --- |
| `native` | `windrust`, `utilitycss` |
| `tailwind-v3-like` | `tailwind-v3-subset` |
| `tailwind-v4-like` | `tailwind-v4-subset` |
| `custom:NAME` | Use a nonempty name containing ASCII letters, digits, dots, hyphens or underscores. |

## Merge

```text
windrust merge [--config PATH] CLASSES...
```

Pass one or more arguments. WindRust joins them with spaces and removes earlier
utilities whose effects are covered by later ones in the same variant and importance
context. Unknown classes are preserved.

```bash
windrust merge 'p-2 flex' p-4 'hover:p-2'
# flex p-4 hover:p-2
```

## Capabilities

```text
windrust capabilities [--config PATH] [--full | --output-dir DIR]
```

```bash
windrust capabilities --config windrust.json
windrust capabilities --full
windrust capabilities --output-dir dist/reference
```

By default this prints a JSON manifest. `--full` prints the expanded text reference.
`--output-dir` creates a directory and writes `capabilities.json`,
`capabilities.schema.json`, `REFERENCE.md`, `llms.txt`, `llms-full.txt` and
`compatibility-report.json`. These two output options are mutually exclusive.
See [Generated capability data](./CAPABILITIES.md) for the contents.

## Exit codes

On the current development branch, scripts can distinguish these outcomes.

| Code | Meaning |
| --- | --- |
| 0 | Success, including help. A build or explanation can succeed with browser warnings. |
| 1 | Invalid candidate, compilation failure, configuration error, I/O failure or watcher failure. |
| 2 | Usage error, such as missing build inputs or incompatible options. |

A failed candidate check still writes its report to stdout. Capture it even when
the process exits with code 1. `validate` requires emitted CSS without error
diagnostics, so a browser-only warning does not fail validation in this checkout.

**Version difference.** Released v0.2.0 binaries return 1 for usage errors and for
warning-only `explain` results. Builds from this source checkout return 2 for usage
errors, and `explain` succeeds when it produces CSS without error diagnostics.
