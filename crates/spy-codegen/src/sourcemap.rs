use spy_parser::{LineIndex, Location, Span};

/// A single mapping between an original SPY `.rs` source construct and its generated Rust span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMapping {
    pub kind: &'static str,
    pub original_span: Span,
    pub original_start: Location,
    pub original_end: Location,
    pub generated_span: Span,
    pub generated_start: Location,
    pub generated_end: Location,
    pub snippet: String,
}

/// Source map linking generated Rust lines/columns back to original SPY `.rs` source locations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceMap {
    pub source_name: Option<String>,
    pub mappings: Vec<SourceMapping>,
}

impl SourceMap {
    /// Creates an empty source map with an optional source file label.
    pub fn new(source_name: Option<String>) -> Self {
        Self {
            source_name,
            mappings: Vec::new(),
        }
    }

    /// Looks up the first lowered SPY mapping covering a 1-based generated line number.
    pub fn lookup_generated_line(&self, gen_line: usize) -> Option<&SourceMapping> {
        self.mappings
            .iter()
            .find(|m| gen_line >= m.generated_start.line && gen_line <= m.generated_end.line)
    }

    /// Looks up the most specific lowered SPY mapping covering a 1-based `(line, column)`
    /// in the generated Rust file, falling back to a line-level match.
    pub fn lookup_generated_location(
        &self,
        gen_line: usize,
        gen_col: usize,
    ) -> Option<&SourceMapping> {
        let exact = self.mappings.iter().find(|m| {
            let after_start = gen_line > m.generated_start.line
                || (gen_line == m.generated_start.line && gen_col >= m.generated_start.column);
            let before_end = gen_line < m.generated_end.line
                || (gen_line == m.generated_end.line && gen_col <= m.generated_end.column);
            after_start && before_end
        });
        exact.or_else(|| self.lookup_generated_line(gen_line))
    }

    /// Renders a human-readable source map table for `spy emit --source-map`.
    pub fn format_table(&self) -> String {
        let label = self.source_name.as_deref().unwrap_or("<input>");
        let mut out = format!(
            "SPY Source Map ({label}, {} mapping(s)):\n",
            self.mappings.len()
        );
        for m in &self.mappings {
            out.push_str(&format!(
                "  gen {}:{}..{}:{}  <-  orig {}:{}..{}:{}  [{}]  `{}`\n",
                m.generated_start.line,
                m.generated_start.column,
                m.generated_end.line,
                m.generated_end.column,
                m.original_start.line,
                m.original_start.column,
                m.original_end.line,
                m.original_end.column,
                m.kind,
                m.snippet,
            ));
        }
        out
    }

    /// Rewrites `rustc` / `cargo` diagnostics so temporary generated paths (like `src/main.rs:21:14`)
    /// point directly to the original SPY `.rs` file and annotate lowered SPY expressions.
    pub fn rewrite_compiler_stderr(
        &self,
        stderr: &str,
        generated_file_hints: &[&str],
        original_source: &str,
        original_path: &str,
    ) -> String {
        if generated_file_hints.is_empty() {
            return stderr.to_owned();
        }
        let orig_index = LineIndex::new(original_source);
        let mut out_lines: Vec<String> = Vec::new();

        for raw_line in stderr.lines() {
            let mut rewritten = raw_line.to_owned();
            let mut matched_mapping: Option<&SourceMapping> = None;

            for hint in generated_file_hints {
                if hint.is_empty() {
                    continue;
                }
                if let Some((updated, maybe_loc)) =
                    rewrite_hint_locations(&rewritten, hint, original_path, self)
                {
                    rewritten = updated;
                    if let Some((gen_line, gen_col)) = maybe_loc {
                        matched_mapping = self.lookup_generated_location(gen_line, gen_col);
                    }
                }
            }

            out_lines.push(rewritten);

            if let Some(m) = matched_mapping {
                let orig_line_text = orig_index.line_text(original_source, m.original_start.line).trim();
                out_lines.push(format!(
                    "   = note: lowered by SPY from {} at {}:{} (`{}`)",
                    m.kind, original_path, m.original_start, m.snippet
                ));
                if !orig_line_text.is_empty() && orig_line_text != m.snippet {
                    out_lines.push(format!(
                        "   = note: original SPY line {}: {}",
                        m.original_start.line, orig_line_text
                    ));
                }
            }
        }

        let mut joined = out_lines.join("\n");
        if stderr.ends_with('\n') {
            joined.push('\n');
        }
        joined
    }
}

fn rewrite_hint_locations(
    line: &str,
    hint: &str,
    original_path: &str,
    source_map: &SourceMap,
) -> Option<(String, Option<(usize, usize)>)> {
    let mut result = String::with_capacity(line.len() + 32);
    let mut cursor = 0usize;
    let mut changed = false;
    let mut first_gen_loc = None;

    while let Some(rel) = line[cursor..].find(hint) {
        let start = cursor + rel;
        let after_hint = start + hint.len();
        result.push_str(&line[cursor..start]);

        if line[after_hint..].starts_with(':')
            && let Some((gen_line, gen_col, consumed)) = parse_line_col(&line[after_hint + 1..])
        {
            changed = true;
            if first_gen_loc.is_none() {
                first_gen_loc = Some((gen_line, gen_col));
            }
            if let Some(m) = source_map.lookup_generated_location(gen_line, gen_col) {
                result.push_str(&format!(
                    "{original_path}:{}:{}",
                    m.original_start.line, m.original_start.column
                ));
            } else {
                result.push_str(&format!("{original_path}:{gen_line}:{gen_col}"));
            }
            cursor = after_hint + 1 + consumed;
            continue;
        }

        // Plain path mention without `:line:col`
        changed = true;
        result.push_str(original_path);
        cursor = after_hint;
    }

    if !changed {
        return None;
    }
    result.push_str(&line[cursor..]);
    Some((result, first_gen_loc))
}

fn parse_line_col(s: &str) -> Option<(usize, usize, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || bytes.get(i) != Some(&b':') {
        return None;
    }
    let line: usize = s[..i].parse().ok()?;
    let col_start = i + 1;
    let mut j = col_start;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j == col_start {
        return None;
    }
    let col: usize = s[col_start..j].parse().ok()?;
    Some((line, col, j))
}
