use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::Write;
use std::num::NonZeroUsize;
use std::ops::Range;

use unicode_width::UnicodeWidthChar;
use word::WordToken;
use word::tokenize_words;

pub mod ansi;
#[cfg(feature = "sized")]
mod console;
mod word;

const VTS_MOVE_TO_ZERO_COL: &str = "\x1B[0G";
const VTS_CLEAR_CURSOR_DOWN: &str = concat!(
  "\x1B[2K", // clear current line
  "\x1B[J",  // clear cursor down
);
const VTS_CLEAR_UNTIL_NEWLINE: &str = "\x1B[K";
const VTS_CLEAR_BELOW_LINE: &str = concat!(
  "\x1B[1B", // move down 1 line
  "\x1B[2K", // clear current line
  "\x1B[J",  // clear cursor down
  "\x1B[1A", // move back up 1 line
);
const MAX_RENDER_BUF_CAP: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextItem<'a> {
  Text(Cow<'a, str>),
  HangingText { text: Cow<'a, str>, indent: u16 },
}

impl<'a> TextItem<'a> {
  pub fn new(text: &'a str) -> Self {
    Self::Text(Cow::Borrowed(text))
  }

  pub fn new_owned(text: String) -> Self {
    Self::Text(Cow::Owned(text))
  }

  pub fn with_hanging_indent(text: &'a str, indent: u16) -> Self {
    Self::HangingText {
      text: Cow::Borrowed(text),
      indent,
    }
  }

  pub fn with_hanging_indent_owned(text: String, indent: u16) -> Self {
    Self::HangingText {
      text: Cow::Owned(text),
      indent,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleSize {
  pub cols: Option<u16>,
  pub rows: Option<u16>,
}

pub struct ConsoleStaticText {
  console_size: Box<dyn (Fn() -> ConsoleSize) + Send + 'static>,
  state: RenderState,
  render_buf: String,
}

impl std::fmt::Debug for ConsoleStaticText {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ConsoleStaticText")
      .field("last_lines", &self.state.last_lines)
      .field("last_size", &self.state.last_size)
      .field(
        "keep_cursor_zero_column",
        &self.state.keep_cursor_zero_column,
      )
      .finish_non_exhaustive()
  }
}

impl ConsoleStaticText {
  pub fn new(
    console_size: impl (Fn() -> ConsoleSize) + Send + 'static,
  ) -> Self {
    Self {
      console_size: Box::new(console_size),
      state: RenderState {
        last_lines: LastLines::default(),
        last_size: None,
        keep_cursor_zero_column: true,
      },
      render_buf: String::new(),
    }
  }

  /// Gets a `ConsoleStaticText` that knows how to get the console size.
  ///
  /// Returns `None` when stderr is not a tty or the console size can't be
  /// retrieved from stderr.
  #[cfg(feature = "sized")]
  pub fn new_sized() -> Option<Self> {
    if !std::io::IsTerminal::is_terminal(&std::io::stderr())
      || console::size().is_none()
    {
      None
    } else {
      Some(Self::new(|| {
        console::size().unwrap_or(ConsoleSize {
          cols: None,
          rows: None,
        })
      }))
    }
  }

  /// Keeps the cursor at the zero column.
  pub fn keep_cursor_zero_column(&mut self, value: bool) {
    self.state.keep_cursor_zero_column = value;
  }

  pub fn console_size(&self) -> ConsoleSize {
    (self.console_size)()
  }

  pub fn eprint_clear(&mut self) -> std::io::Result<()> {
    self.eprint_clear_with_size(self.console_size())
  }

  pub fn eprint_clear_with_size(
    &mut self,
    size: ConsoleSize,
  ) -> std::io::Result<()> {
    if self.state.last_lines.is_empty() {
      return Ok(());
    }
    self.render_buf.clear();
    if self.state.write_render_clear(size, &mut self.render_buf) {
      std::io::stderr().write_all(self.render_buf.as_bytes())?;
    }
    self.state.last_lines.clear();
    self.state.last_size = Some(size);
    Ok(())
  }

  pub fn render_clear(&mut self) -> Option<String> {
    let size = self.console_size();
    self.render_clear_with_size(size)
  }

  pub fn render_clear_with_size(
    &mut self,
    size: ConsoleSize,
  ) -> Option<String> {
    if self.state.last_lines.is_empty() {
      return None;
    }
    let mut text = String::new();
    let emitted = self.state.write_render_clear(size, &mut text);
    self.state.last_lines.clear();
    self.state.last_size = Some(size);
    if emitted { Some(text) } else { None }
  }

  pub fn eprint(&mut self, new_text: &str) -> std::io::Result<()> {
    self.eprint_with_size(new_text, self.console_size())
  }

  pub fn eprint_with_size(
    &mut self,
    new_text: &str,
    size: ConsoleSize,
  ) -> std::io::Result<()> {
    if new_text.is_empty() {
      self.eprint_clear_with_size(size)
    } else {
      self.eprint_items_with_size([TextItem::new(new_text)].iter(), size)
    }
  }

  pub fn render(&mut self, new_text: &str) -> Option<String> {
    self.render_with_size(new_text, self.console_size())
  }

  pub fn render_with_size(
    &mut self,
    new_text: &str,
    size: ConsoleSize,
  ) -> Option<String> {
    if new_text.is_empty() {
      self.render_clear_with_size(size)
    } else {
      self.render_items_with_size([TextItem::new(new_text)].iter(), size)
    }
  }

  pub fn eprint_items<'a>(
    &mut self,
    text_items: impl DoubleEndedIterator<Item = &'a TextItem<'a>>,
  ) -> std::io::Result<()> {
    self.eprint_items_with_size(text_items, self.console_size())
  }

  pub fn eprint_items_with_size<'a>(
    &mut self,
    text_items: impl DoubleEndedIterator<Item = &'a TextItem<'a>>,
    size: ConsoleSize,
  ) -> std::io::Result<()> {
    let rendered = render_items(text_items, size);
    self.render_buf.clear();
    let emitted =
      self
        .state
        .write_render_items(&rendered, size, &mut self.render_buf);
    if emitted {
      let result = std::io::stderr().write_all(self.render_buf.as_bytes());
      self.render_buf.clear();
      if self.render_buf.capacity() > MAX_RENDER_BUF_CAP {
        self.render_buf.shrink_to(MAX_RENDER_BUF_CAP);
      }
      result?;
      self.state.commit_items(&rendered, size);
    } else if rendered.lines.is_empty() {
      self.state.last_lines.clear();
      self.state.last_size = Some(size);
    }
    Ok(())
  }

  pub fn render_items<'a>(
    &mut self,
    text_items: impl DoubleEndedIterator<Item = &'a TextItem<'a>>,
  ) -> Option<String> {
    self.render_items_with_size(text_items, self.console_size())
  }

  pub fn render_items_with_size<'a>(
    &mut self,
    text_items: impl DoubleEndedIterator<Item = &'a TextItem<'a>>,
    size: ConsoleSize,
  ) -> Option<String> {
    let rendered = render_items(text_items, size);
    let mut text = String::new();
    let emitted = self.state.write_render_items(&rendered, size, &mut text);
    if emitted {
      self.state.commit_items(&rendered, size);
      Some(text)
    } else {
      if rendered.lines.is_empty() {
        self.state.last_lines.clear();
        self.state.last_size = Some(size);
      }
      None
    }
  }
}

struct RenderedLines<'a> {
  leading_sgr: Vec<&'a str>,
  lines: Vec<PendingLine<'a>>,
}

impl RenderedLines<'_> {
  fn leading_sgr_bytes(&self) -> usize {
    self.leading_sgr.iter().map(|s| s.len()).sum()
  }
}

struct RenderState {
  last_lines: LastLines,
  last_size: Option<ConsoleSize>,
  keep_cursor_zero_column: bool,
}

impl RenderState {
  fn write_render_clear(&self, size: ConsoleSize, out: &mut String) -> bool {
    let last_line_count = if self.last_size == Some(size) {
      self.last_lines.len()
    } else {
      resized_line_count(&self.last_lines, size)
    };
    if last_line_count == 0 {
      return false;
    }
    let move_up_count = last_line_count - 1;
    let cap = VTS_MOVE_TO_ZERO_COL.len()
      + vts_move_up_len(move_up_count)
      + VTS_CLEAR_CURSOR_DOWN.len();
    out.reserve(cap);
    out.push_str(VTS_MOVE_TO_ZERO_COL);
    push_vts_move_up(out, move_up_count);
    out.push_str(VTS_CLEAR_CURSOR_DOWN);
    true
  }

  fn write_render_items(
    &self,
    rendered: &RenderedLines<'_>,
    size: ConsoleSize,
    out: &mut String,
  ) -> bool {
    let new_lines = &rendered.lines;
    if new_lines.is_empty() {
      return false;
    }
    let is_terminal_different_size = self.last_size != Some(size);
    if !is_terminal_different_size && self.last_lines.equals_rendered(rendered)
    {
      return false;
    }

    let last_line_count = if is_terminal_different_size {
      resized_line_count(&self.last_lines, size)
    } else {
      self.last_lines.len()
    };
    let move_up_count = last_line_count.saturating_sub(1);
    let mut cap = VTS_MOVE_TO_ZERO_COL.len()
      + vts_move_up_len(move_up_count)
      + rendered.leading_sgr_bytes();
    if is_terminal_different_size {
      cap += VTS_CLEAR_CURSOR_DOWN.len();
    }
    cap += new_lines.len().saturating_sub(1) * 2;
    for (i, new_line) in new_lines.iter().enumerate() {
      cap += new_line.byte_len();
      if !is_terminal_different_size
        && size.cols.is_none_or(|w| new_line.char_width < w as usize)
        && i < self.last_lines.len()
        && self.last_lines.char_width(i) > new_line.char_width
      {
        cap += VTS_CLEAR_UNTIL_NEWLINE.len();
      }
    }
    if !is_terminal_different_size && last_line_count > new_lines.len() {
      cap += VTS_CLEAR_BELOW_LINE.len();
    }
    if self.keep_cursor_zero_column {
      cap += VTS_MOVE_TO_ZERO_COL.len();
    }
    out.reserve(cap);

    out.push_str(VTS_MOVE_TO_ZERO_COL);
    push_vts_move_up(out, move_up_count);
    if is_terminal_different_size {
      out.push_str(VTS_CLEAR_CURSOR_DOWN);
    }
    for (i, new_line) in new_lines.iter().enumerate() {
      if i > 0 {
        out.push_str("\r\n");
      } else {
        for sgr in &rendered.leading_sgr {
          out.push_str(sgr);
        }
      }
      new_line.write_to(out);
      if !is_terminal_different_size
        && size.cols.is_none_or(|w| new_line.char_width < w as usize)
        && i < self.last_lines.len()
        && self.last_lines.char_width(i) > new_line.char_width
      {
        out.push_str(VTS_CLEAR_UNTIL_NEWLINE);
      }
    }
    if !is_terminal_different_size && last_line_count > new_lines.len() {
      out.push_str(VTS_CLEAR_BELOW_LINE);
    }
    if self.keep_cursor_zero_column {
      out.push_str(VTS_MOVE_TO_ZERO_COL);
    }
    true
  }

  fn commit_items(&mut self, rendered: &RenderedLines<'_>, size: ConsoleSize) {
    self.last_lines.replace_with_rendered(rendered);
    self.last_size = Some(size);
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LineMeta {
  start: usize,
  end: usize,
  char_width: usize,
}

#[derive(Default)]
struct LastLines {
  buf: String,
  lines: Vec<LineMeta>,
}

impl std::fmt::Debug for LastLines {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    struct DebugLine<'a> {
      char_width: usize,
      text: &'a str,
    }

    impl std::fmt::Debug for DebugLine<'_> {
      fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Line")
          .field("char_width", &self.char_width)
          .field("text", &self.text)
          .finish()
      }
    }

    let mut list = f.debug_list();
    for meta in &self.lines {
      list.entry(&DebugLine {
        char_width: meta.char_width,
        text: &self.buf[meta.start..meta.end],
      });
    }
    list.finish()
  }
}

impl LastLines {
  fn is_empty(&self) -> bool {
    self.lines.is_empty()
  }

  fn len(&self) -> usize {
    self.lines.len()
  }

  fn line_str(&self, index: usize) -> &str {
    let meta = self.lines[index];
    &self.buf[meta.start..meta.end]
  }

  fn char_width(&self, index: usize) -> usize {
    self.lines[index].char_width
  }

  fn clear(&mut self) {
    self.buf.clear();
    self.lines.clear();
  }

  fn equals_rendered(&self, rendered: &RenderedLines<'_>) -> bool {
    let new_lines = &rendered.lines;
    if self.lines.len() != new_lines.len() {
      return false;
    }
    for (i, (meta, pl)) in self.lines.iter().zip(new_lines.iter()).enumerate() {
      let mut expected = &self.buf[meta.start..meta.end];
      if i == 0 && !rendered.leading_sgr.is_empty() {
        for sgr in &rendered.leading_sgr {
          let Some(rest) = expected.strip_prefix(sgr) else {
            return false;
          };
          expected = rest;
        }
      }
      if meta.char_width != pl.char_width || expected.len() != pl.byte_len() {
        return false;
      }
      if !pl.eq_str(expected) {
        return false;
      }
    }
    true
  }

  fn replace_with_rendered(&mut self, rendered: &RenderedLines<'_>) {
    let new_lines = &rendered.lines;
    self.buf.clear();
    self.lines.clear();
    let total_bytes = rendered.leading_sgr_bytes()
      + new_lines.iter().map(PendingLine::byte_len).sum::<usize>();
    self.buf.reserve(total_bytes);
    self.lines.reserve(new_lines.len());
    for (i, pl) in new_lines.iter().enumerate() {
      let start = self.buf.len();
      if i == 0 {
        for sgr in &rendered.leading_sgr {
          self.buf.push_str(sgr);
        }
      }
      pl.write_to(&mut self.buf);
      let end = self.buf.len();
      self.lines.push(LineMeta {
        start,
        end,
        char_width: pl.char_width,
      });
    }
  }
}

enum LineSegments {
  Empty,
  Single(Range<usize>),
  Multiple(Vec<Range<usize>>),
}

// A line described as borrowed byte ranges within its source paragraph plus a
// hanging-indent prefix. Contiguous ranges coalesce into a single span so most
// lines allocate no `Vec`, and output bytes are written directly without
// per-line `String` allocations.
struct PendingLine<'a> {
  source: &'a str,
  indent: usize,
  segments: LineSegments,
  total_bytes: usize,
  char_width: usize,
}

impl<'a> PendingLine<'a> {
  fn new(source: &'a str, indent: usize) -> Self {
    Self {
      source,
      indent,
      segments: LineSegments::Empty,
      total_bytes: 0,
      char_width: indent,
    }
  }

  fn push_range(&mut self, range: Range<usize>, visible_width: usize) {
    let len = range.len();
    if len == 0 {
      return;
    }
    match &mut self.segments {
      LineSegments::Empty => {
        self.segments = LineSegments::Single(range);
      }
      LineSegments::Single(cur) => {
        if cur.end == range.start {
          cur.end = range.end;
        } else {
          let prev = cur.clone();
          self.segments = LineSegments::Multiple(vec![prev, range]);
        }
      }
      LineSegments::Multiple(ranges) => {
        if let Some(last) = ranges.last_mut()
          && last.end == range.start
        {
          last.end = range.end;
        } else {
          ranges.push(range);
        }
      }
    }
    self.total_bytes += len;
    self.char_width += visible_width;
  }

  fn byte_len(&self) -> usize {
    self.indent + self.total_bytes
  }

  fn write_to(&self, out: &mut String) {
    push_spaces(out, self.indent);
    match &self.segments {
      LineSegments::Empty => {}
      LineSegments::Single(range) => {
        out.push_str(&self.source[range.clone()]);
      }
      LineSegments::Multiple(ranges) => {
        for range in ranges {
          out.push_str(&self.source[range.clone()]);
        }
      }
    }
  }

  fn eq_str(&self, expected: &str) -> bool {
    if expected.len() != self.byte_len() {
      return false;
    }
    let bytes = expected.as_bytes();
    if self.indent > 0 && !bytes[..self.indent].iter().all(|&b| b == b' ') {
      return false;
    }
    let mut rest = &bytes[self.indent..];
    match &self.segments {
      LineSegments::Empty => rest.is_empty(),
      LineSegments::Single(range) => {
        rest == &self.source.as_bytes()[range.clone()]
      }
      LineSegments::Multiple(ranges) => {
        let src = self.source.as_bytes();
        for range in ranges {
          let seg = &src[range.clone()];
          if !rest.starts_with(seg) {
            return false;
          }
          rest = &rest[seg.len()..];
        }
        rest.is_empty()
      }
    }
  }

  fn has_content(&self) -> bool {
    !matches!(self.segments, LineSegments::Empty) || self.indent > 0
  }

  fn has_visible_content(&self) -> bool {
    self.char_width > self.indent
  }

  fn first_segment_start(&self) -> Option<usize> {
    match &self.segments {
      LineSegments::Empty => None,
      LineSegments::Single(range) => Some(range.start),
      LineSegments::Multiple(ranges) => ranges.first().map(|r| r.start),
    }
  }
}

fn resized_line_count(last_lines: &LastLines, size: ConsoleSize) -> usize {
  if last_lines.is_empty() || size.rows == Some(0) {
    return 0;
  }
  let max_rows = size.rows.map(|r| r as usize);
  let Some(terminal_width) = size.cols.map(|c| c as usize) else {
    return max_rows.map_or(last_lines.len(), |m| last_lines.len().min(m));
  };

  let mut total = 0;
  for i in 0..last_lines.len() {
    let raw = last_lines.line_str(i);
    if terminal_width > 0 && !ansi::has_escape_byte(raw) {
      if last_lines.char_width(i) <= terminal_width {
        total += 1;
      } else if raw.bytes().all(|b| b.wrapping_sub(0x20) < 0x5f) {
        total += raw.len().div_ceil(terminal_width);
      } else {
        let mut count = 0;
        let mut rows = 1;
        advance_wrapped_plain_chunk(raw, terminal_width, &mut count, &mut rows);
        total += rows;
      }
    } else {
      let mut count = 0;
      let mut rows = 1;
      ansi::for_each_token(raw, |token| {
        let chunk = &raw[token.range];
        if token.is_escape {
          if chunk == "\u{1b}[1C" {
            if count + 1 > terminal_width && count > 0 {
              rows += 1;
              count = 1;
            } else {
              count += 1;
            }
          }
          return;
        }
        advance_wrapped_plain_chunk(
          chunk,
          terminal_width,
          &mut count,
          &mut rows,
        );
      });
      total += rows;
    }
    if let Some(m) = max_rows
      && total >= m
    {
      return m;
    }
  }
  total
}

fn advance_wrapped_plain_chunk(
  chunk: &str,
  terminal_width: usize,
  count: &mut usize,
  rows: &mut usize,
) {
  for c in chunk.chars() {
    if c == '\t' {
      // clamp tabs at the right margin without shrinking past an already
      // overflowing column (e.g. cols: 0 or wide char at cols: 1)
      if *count < terminal_width {
        *count = (*count + ansi::tab_advance(*count)).min(terminal_width);
      }
    } else {
      let width = UnicodeWidthChar::width(c).unwrap_or(0);
      if width > 0 && *count + width > terminal_width && *count > 0 {
        *rows += 1;
        *count = width;
      } else {
        *count += width;
      }
    }
  }
}

fn render_items<'a>(
  text_items: impl DoubleEndedIterator<Item = &'a TextItem<'a>>,
  size: ConsoleSize,
) -> RenderedLines<'a> {
  let terminal_width = size.cols.map(|c| c as usize);
  let terminal_height = size.rows.map(|c| c as usize);

  // process items bottom-up so thousands of text items don't force
  // rendering work we'd immediately truncate away. accumulate lines
  // in reverse, stopping once we've filled the console height.
  let mut iter = text_items.rev().peekable();
  let mut rev_lines: Vec<PendingLine<'a>> = match terminal_height {
    Some(h) if iter.peek().is_some() => Vec::with_capacity(h.min(64)),
    _ => Vec::new(),
  };
  let mut para_buf: VecDeque<PendingLine<'a>> = VecDeque::new();
  let mut leading_sgr: Vec<&'a str> = Vec::new();
  for item in iter {
    if let Some(h) = terminal_height
      && rev_lines.len() >= h
    {
      break;
    }
    let (text, indent) = match item {
      TextItem::Text(text) => (text.as_ref(), 0usize),
      TextItem::HangingText { text, indent } => {
        (text.as_ref(), *indent as usize)
      }
    };
    if let Some(skipped_prefix) = render_text_into(
      text,
      indent,
      terminal_width,
      terminal_height,
      &mut rev_lines,
      &mut para_buf,
    ) {
      ansi::collect_active_sgr(skipped_prefix, &mut leading_sgr);
      break;
    }
  }
  rev_lines.reverse();

  // ensure there's always 1 line unless height is 0
  if rev_lines.is_empty() && terminal_height != Some(0) {
    rev_lines.push(PendingLine::new("", 0));
  }
  RenderedLines {
    leading_sgr,
    lines: rev_lines,
  }
}

// Appends pending lines for a single text item directly into `rev_lines` in
// bottom-up order, iterating paragraphs lazily from the end so skipped
// paragraphs above the visible window are never scanned or wrapped. Returns
// the skipped prefix slice of `text` when lines were truncated off the top.
fn render_text_into<'a>(
  text: &'a str,
  hanging_indent: usize,
  terminal_width: Option<usize>,
  terminal_height: Option<usize>,
  rev_lines: &mut Vec<PendingLine<'a>>,
  para_buf: &mut VecDeque<PendingLine<'a>>,
) -> Option<&'a str> {
  if terminal_height.is_some_and(|h| rev_lines.len() >= h) {
    return None;
  }
  if text.is_empty() {
    rev_lines.push(PendingLine::new("", 0));
    return None;
  }

  let had_trailing_lf = text.ends_with('\n');
  let mut para_end = if had_trailing_lf {
    text.len() - 1
  } else {
    text.len()
  };

  for (rev_idx, raw_p) in text.rsplit_terminator('\n').enumerate() {
    let para_start = para_end - raw_p.len();
    // strip the '\r' of any CRLF pair while keeping a lone trailing '\r'
    let p = if rev_idx > 0 || had_trailing_lf {
      raw_p.strip_suffix('\r').unwrap_or(raw_p)
    } else {
      raw_p
    };

    match terminal_width {
      None => {
        let mut pl = PendingLine::new(p, 0);
        if !p.is_empty() {
          pl.push_range(0..p.len(), ansi::visible_width(p));
        }
        rev_lines.push(pl);
      }
      Some(terminal_width) => {
        let remaining =
          terminal_height.and_then(|h| NonZeroUsize::new(h - rev_lines.len()));
        para_buf.clear();
        let last_line = wrap_paragraph_into(
          p,
          hanging_indent,
          terminal_width,
          remaining,
          para_buf,
        );
        match last_line {
          None if para_buf.is_empty() => {
            // an empty or whitespace-only paragraph still occupies one line
            rev_lines.push(PendingLine::new("", 0));
          }
          last_line => {
            if let Some(pl) = last_line {
              rev_lines.push(pl);
            }
            while let Some(pl) = para_buf.pop_back() {
              rev_lines.push(pl);
            }
          }
        }
      }
    }

    if let Some(h) = terminal_height
      && rev_lines.len() >= h
    {
      let seg_start = rev_lines.last().and_then(|l| l.first_segment_start());
      let skipped_end = para_start + seg_start.unwrap_or(0);
      return (skipped_end > 0).then(|| &text[..skipped_end]);
    }
    para_end = para_start.saturating_sub(1);
  }
  None
}

// wraps a single paragraph, placing any completed wrapped lines in `lines`
// (capped at `max_lines - 1`) and returning the final line so unwrapped
// paragraphs never touch `lines`
fn wrap_paragraph_into<'a>(
  text: &'a str,
  hanging_indent: usize,
  terminal_width: usize,
  max_lines: Option<NonZeroUsize>,
  lines: &mut VecDeque<PendingLine<'a>>,
) -> Option<PendingLine<'a>> {
  let trimmed = text.trim_end_matches(' ');
  if trimmed.len() <= terminal_width
    && trimmed.bytes().all(|b| b.wrapping_sub(0x20) < 0x5f)
  {
    return if trimmed.is_empty() {
      None
    } else {
      let mut pl = PendingLine::new(text, 0);
      pl.push_range(0..trimmed.len(), trimmed.len());
      Some(pl)
    };
  }

  let hanging_indent = if hanging_indent >= terminal_width {
    0
  } else {
    hanging_indent
  };
  let half_available_width = (terminal_width - hanging_indent) / 2;
  let mut current_line = PendingLine::new(text, 0);
  let mut line_width: usize = 0;
  let mut pending_whitespace: Option<(Range<usize>, usize)> = None;
  let mut token_start = 0;

  for token in tokenize_words(text) {
    let token_len = token.len();
    let token_range = token_start..token_start + token_len;
    token_start += token_len;

    match token {
      WordToken::Word(word) => {
        match ansi::bounded_visible_width(word, half_available_width) {
          None => {
            let first_width = first_visible_width(word);
            if line_width + first_width > terminal_width {
              if current_line.has_visible_content() {
                push_bounded(
                  lines,
                  std::mem::replace(
                    &mut current_line,
                    PendingLine::new(text, hanging_indent),
                  ),
                  max_lines,
                );
                line_width = hanging_indent;
              } else {
                line_width = current_line.char_width;
              }
              pending_whitespace = None;
            } else if let Some((ws_range, ws_width)) = pending_whitespace.take()
            {
              current_line.push_range(ws_range, ws_width);
            }

            if terminal_width > 0
              && word.bytes().all(|b| b.wrapping_sub(0x20) < 0x5f)
            {
              wrap_ascii_long_word(
                text,
                token_range,
                hanging_indent,
                terminal_width,
                max_lines,
                lines,
                &mut current_line,
                &mut line_width,
              );
            } else if !ansi::has_escape_byte(word) {
              wrap_plain_chunk(
                text,
                token_range.start,
                word,
                hanging_indent,
                terminal_width,
                max_lines,
                lines,
                &mut current_line,
                &mut line_width,
              );
            } else {
              // break the word at char boundaries across multiple lines,
              // preserving ANSI escapes as zero-width segments (except \x1b[1C)
              ansi::for_each_token(word, |ansi_token| {
                let abs_start = token_range.start + ansi_token.range.start;
                let abs_end = token_range.start + ansi_token.range.end;
                let chunk = &word[ansi_token.range];
                if ansi_token.is_escape {
                  if chunk == "\u{1b}[1C" {
                    if line_width + 1 > terminal_width
                      && current_line.has_visible_content()
                    {
                      push_bounded(
                        lines,
                        std::mem::replace(
                          &mut current_line,
                          PendingLine::new(text, hanging_indent),
                        ),
                        max_lines,
                      );
                      line_width = hanging_indent;
                    }
                    current_line.push_range(abs_start..abs_end, 1);
                    line_width += 1;
                  } else {
                    current_line.push_range(abs_start..abs_end, 0);
                  }
                  return;
                }
                wrap_plain_chunk(
                  text,
                  abs_start,
                  chunk,
                  hanging_indent,
                  terminal_width,
                  max_lines,
                  lines,
                  &mut current_line,
                  &mut line_width,
                );
              });
            }
          }
          Some(0) => {
            if line_width > terminal_width {
              pending_whitespace = None;
              line_width = current_line.char_width;
            } else if let Some((ws_range, ws_width)) = pending_whitespace.take()
            {
              current_line.push_range(ws_range, ws_width);
            }
            current_line.push_range(token_range, 0);
          }
          Some(word_width) => {
            if line_width + word_width > terminal_width {
              if current_line.has_visible_content() {
                push_bounded(
                  lines,
                  std::mem::replace(
                    &mut current_line,
                    PendingLine::new(text, hanging_indent),
                  ),
                  max_lines,
                );
                line_width = hanging_indent;
              } else {
                line_width = current_line.char_width;
              }
              pending_whitespace = None;
            }
            if let Some((ws_range, ws_width)) = pending_whitespace.take() {
              current_line.push_range(ws_range, ws_width);
            }
            current_line.push_range(token_range, word_width);
            line_width += word_width;
          }
        }
      }
      WordToken::WhiteSpace(ws) => {
        let ws_width = visible_whitespace_width(ws, line_width);
        pending_whitespace = Some((token_range, ws_width));
        line_width += ws_width;
      }
      WordToken::LfNewLine | WordToken::CrlfNewLine => {
        // the caller splits on '\n' before invoking this function, so
        // paragraphs never contain newline tokens
        debug_assert!(false, "unexpected newline token in wrap_paragraph_into");
      }
    }
  }

  if current_line.has_content() {
    Some(current_line)
  } else {
    None
  }
}

#[allow(clippy::too_many_arguments)]
fn wrap_ascii_long_word<'a>(
  source: &'a str,
  word_range: Range<usize>,
  hanging_indent: usize,
  terminal_width: usize,
  max_lines: Option<NonZeroUsize>,
  lines: &mut VecDeque<PendingLine<'a>>,
  current_line: &mut PendingLine<'a>,
  line_width: &mut usize,
) {
  let word_len = word_range.len();
  let first_cap = terminal_width.saturating_sub(*line_width);
  debug_assert!(first_cap > 0);
  if word_len <= first_cap {
    current_line.push_range(word_range, word_len);
    *line_width += word_len;
    return;
  }

  let rem_start = word_range.start + first_cap;
  let rem_len = word_range.end - rem_start;
  let cont_width = terminal_width - hanging_indent;
  let num_cont_lines = rem_len.div_ceil(cont_width);

  if let Some(max) = max_lines
    && num_cont_lines >= max.get()
  {
    let max = max.get();
    lines.clear();
    let start_cont = num_cont_lines - max;
    let mut offset = rem_start + start_cont * cont_width;
    for _ in 0..max - 1 {
      let mut pl = PendingLine::new(source, hanging_indent);
      pl.push_range(offset..offset + cont_width, cont_width);
      lines.push_back(pl);
      offset += cont_width;
    }
    let tail_len = word_range.end - offset;
    let mut pl = PendingLine::new(source, hanging_indent);
    pl.push_range(offset..word_range.end, tail_len);
    *current_line = pl;
    *line_width = hanging_indent + tail_len;
    return;
  }

  current_line.push_range(word_range.start..rem_start, first_cap);
  push_bounded(
    lines,
    std::mem::replace(current_line, PendingLine::new(source, hanging_indent)),
    max_lines,
  );
  let mut offset = rem_start;
  while word_range.end - offset > cont_width {
    let mut pl = PendingLine::new(source, hanging_indent);
    pl.push_range(offset..offset + cont_width, cont_width);
    push_bounded(lines, pl, max_lines);
    offset += cont_width;
  }
  let tail_len = word_range.end - offset;
  current_line.push_range(offset..word_range.end, tail_len);
  *line_width = hanging_indent + tail_len;
}

#[allow(clippy::too_many_arguments)]
fn wrap_plain_chunk<'a>(
  source: &'a str,
  chunk_start: usize,
  chunk: &'a str,
  hanging_indent: usize,
  terminal_width: usize,
  max_lines: Option<NonZeroUsize>,
  lines: &mut VecDeque<PendingLine<'a>>,
  current_line: &mut PendingLine<'a>,
  line_width: &mut usize,
) {
  let mut seg_start = 0;
  let mut seg_width = 0;
  let mut byte_pos = 0;
  for c in chunk.chars() {
    let c_len = c.len_utf8();
    let char_width = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
    if char_width > 0
      && *line_width + char_width > terminal_width
      && (seg_width > 0 || current_line.has_visible_content())
    {
      if byte_pos > seg_start {
        current_line.push_range(
          (chunk_start + seg_start)..(chunk_start + byte_pos),
          seg_width,
        );
      }
      push_bounded(
        lines,
        std::mem::replace(
          current_line,
          PendingLine::new(source, hanging_indent),
        ),
        max_lines,
      );
      *line_width = hanging_indent;
      seg_start = byte_pos;
      seg_width = 0;
    }
    *line_width += char_width;
    seg_width += char_width;
    byte_pos += c_len;
  }
  if byte_pos > seg_start {
    current_line.push_range(
      (chunk_start + seg_start)..(chunk_start + byte_pos),
      seg_width,
    );
  }
}

#[inline]
fn push_bounded<'a>(
  lines: &mut VecDeque<PendingLine<'a>>,
  line: PendingLine<'a>,
  max_lines: Option<NonZeroUsize>,
) {
  if let Some(max) = max_lines {
    // caller keeps `current_line` separately, so `lines` holds at most max - 1
    let max_prev = max.get() - 1;
    if max_prev == 0 {
      return;
    }
    if lines.len() >= max_prev {
      lines.pop_front();
    }
  }
  lines.push_back(line);
}

fn first_visible_width(word: &str) -> usize {
  if let Some(&first_byte) = word.as_bytes().first()
    && first_byte.wrapping_sub(0x20) < 0x5f
  {
    return 1;
  }
  let mut first = 0;
  ansi::for_each_token(word, |token| {
    if first > 0 {
      return;
    }
    let chunk = &word[token.range];
    if token.is_escape {
      if chunk == "\u{1b}[1C" {
        first = 1;
      }
      return;
    }
    for c in chunk.chars() {
      let width = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
      if width > 0 {
        first = width;
        break;
      }
    }
  });
  first
}

fn visible_whitespace_width(s: &str, start_col: usize) -> usize {
  if s.is_ascii() && !s.as_bytes().contains(&b'\t') {
    return s.len();
  }
  let mut col = start_col;
  for c in s.chars() {
    if c == '\t' {
      col += ansi::tab_advance(col);
    } else {
      col += UnicodeWidthChar::width(c).unwrap_or(1);
    }
  }
  col - start_col
}

fn push_spaces(out: &mut String, mut count: usize) {
  const SPACES: &str = "                                ";
  while count >= SPACES.len() {
    out.push_str(SPACES);
    count -= SPACES.len();
  }
  if count > 0 {
    out.push_str(&SPACES[..count]);
  }
}

fn push_vts_move_up(out: &mut String, count: usize) {
  if count == 1 {
    out.push_str("\x1B[1A");
  } else if count > 1 {
    use std::fmt::Write;
    let _ = write!(out, "\x1B[{}A", count);
  }
}

fn vts_move_up_len(count: usize) -> usize {
  if count == 0 {
    0
  } else {
    3 + count.ilog10() as usize + 1
  }
}

#[cfg(test)]
mod test {
  use std::sync::Arc;
  use std::sync::Mutex;

  use crate::ConsoleSize;
  use crate::ConsoleStaticText;
  use crate::TextItem;
  use crate::VTS_CLEAR_CURSOR_DOWN;
  use crate::VTS_CLEAR_UNTIL_NEWLINE;
  use crate::VTS_MOVE_TO_ZERO_COL;

  fn vts_move_up(count: usize) -> String {
    if count == 0 {
      String::new()
    } else {
      format!("\x1B[{}A", count)
    }
  }

  fn vts_move_down(count: usize) -> String {
    if count == 0 {
      String::new()
    } else {
      format!("\x1B[{}B", count)
    }
  }

  fn test_mappings() -> Vec<(String, String)> {
    let mut mappings = Vec::new();
    for i in 1..10 {
      mappings.push((format!("~CUP{}~", i), vts_move_up(i)));
      mappings.push((format!("~CDOWN{}~", i), vts_move_down(i)));
    }
    mappings.push((
      "~CLEAR_CDOWN~".to_string(),
      VTS_CLEAR_CURSOR_DOWN.to_string(),
    ));
    mappings.push((
      "~CLEAR_UNTIL_NEWLINE~".to_string(),
      VTS_CLEAR_UNTIL_NEWLINE.to_string(),
    ));
    mappings.push(("~MOVE0~".to_string(), VTS_MOVE_TO_ZERO_COL.to_string()));
    mappings
  }

  struct Tester {
    inner: ConsoleStaticText,
    size: Arc<Mutex<ConsoleSize>>,
    mappings: Vec<(String, String)>,
  }

  impl Tester {
    pub fn new() -> Self {
      let size = Arc::new(Mutex::new(ConsoleSize {
        cols: Some(10),
        rows: Some(10),
      }));
      Self {
        inner: {
          let size = size.clone();
          ConsoleStaticText::new(move || *size.lock().unwrap())
        },
        size,
        mappings: test_mappings(),
      }
    }

    pub fn set_cols(&self, cols: Option<u16>) {
      self.size.lock().unwrap().cols = cols;
    }

    pub fn set_rows(&self, rows: Option<u16>) {
      self.size.lock().unwrap().rows = rows;
    }

    /// Keeps the cursor displaying at the zero column (default).
    ///
    /// When set to `false`, this will keep the cursor at the end
    /// of the line.
    pub fn keep_cursor_zero_column(&mut self, value: bool) {
      self.inner.keep_cursor_zero_column(value);
    }

    pub fn render(&mut self, text: &str) -> Option<String> {
      self
        .inner
        .render(&self.map_text_to(text))
        .map(|text| self.map_text_from(&text))
    }

    pub fn render_clear(&mut self) -> Option<String> {
      self
        .inner
        .render_clear()
        .map(|text| self.map_text_from(&text))
    }

    fn map_text_to(&self, text: &str) -> String {
      let mut text = text.to_string();
      for (from, to) in &self.mappings {
        text = text.replace(from, to);
      }
      text
    }

    fn map_text_from(&self, text: &str) -> String {
      let mut text = text.to_string();
      for (to, from) in &self.mappings {
        text = text.replace(from, to);
      }
      text
    }
  }

  #[test]
  fn renders() {
    let mut tester = Tester::new();
    let result = tester.render("01234567890123456").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~0123456789\r\n0123456~MOVE0~");
    let result = tester.render("123").unwrap();
    assert_eq!(
      result,
      "~MOVE0~~CUP1~123~CLEAR_UNTIL_NEWLINE~~CDOWN1~~CLEAR_CDOWN~~CUP1~~MOVE0~",
    );
    let result = tester.render_clear().unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~");

    let mut tester = Tester::new();
    let result = tester.render("1").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~1~MOVE0~");
    let result = tester.render("").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~");

    // should not add a move0 here
    tester.keep_cursor_zero_column(false);
    let result = tester.render("1").unwrap();
    assert_eq!(result, "~MOVE0~1");
  }

  #[test]
  fn moves_long_text_multiple_lines() {
    let mut tester = Tester::new();
    let result = tester.render("012345 67890").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~012345\r\n67890~MOVE0~");
    let result = tester.render("01234567890 67890").unwrap();
    assert_eq!(result, "~MOVE0~~CUP1~0123456789\r\n0 67890~MOVE0~");
  }

  #[test]
  fn text_with_blank_line() {
    let mut tester = Tester::new();
    let result = tester.render("012345\r\n\r\n67890").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~012345\r\n\r\n67890~MOVE0~");
    let result = tester.render("123").unwrap();
    assert_eq!(
      result,
      "~MOVE0~~CUP2~123~CLEAR_UNTIL_NEWLINE~~CDOWN1~~CLEAR_CDOWN~~CUP1~~MOVE0~"
    );
  }

  // Lots of text items must only render the bottom ones that fit on
  // screen — see https://github.com/dsherret/console_static_text/issues/1
  #[test]
  fn truncates_many_items_to_console_height() {
    let size = ConsoleSize {
      cols: Some(20),
      rows: Some(3),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items: Vec<TextItem> = (0..1000)
      .map(|i| TextItem::new_owned(format!("line {}", i)))
      .collect();
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert!(result.contains("line 997"));
    assert!(result.contains("line 998"));
    assert!(result.contains("line 999"));
    assert!(!result.contains("line 996"));
    assert!(!result.contains("line 0"));
  }

  // A single item with thousands of paragraphs should only render the ones
  // that fit — the paragraph-level bottom-up pass skips wrapping for the rest.
  #[test]
  fn truncates_many_paragraphs_in_single_item() {
    let size = ConsoleSize {
      cols: Some(20),
      rows: Some(3),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let text = (0..1000)
      .map(|i| format!("line {}", i))
      .collect::<Vec<_>>()
      .join("\n");
    let items = [TextItem::new_owned(text)];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert!(result.contains("line 997"));
    assert!(result.contains("line 998"));
    assert!(result.contains("line 999"));
    assert!(!result.contains("line 996"));
    assert!(!result.contains("line 0"));
  }

  #[test]
  fn rerenders_on_ansi_only_changes() {
    let mut tester = Tester::new();
    let result = tester.render("\x1b[31mhi\x1b[0m").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~\x1b[31mhi\x1b[0m~MOVE0~");
    assert_eq!(tester.render("\x1b[31mhi\x1b[0m"), None);

    let result = tester.render("\x1b[32mhi\x1b[0m").unwrap();
    assert_eq!(result, "~MOVE0~\x1b[32mhi\x1b[0m~MOVE0~");
  }

  #[test]
  fn clear_on_empty_or_repeated_returns_none() {
    let mut tester = Tester::new();
    assert_eq!(tester.render_clear(), None);
    assert_eq!(tester.render_clear(), None);

    let result = tester.render("hi").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~hi~MOVE0~");

    // clear after resize updates last_size so later clears/redraws stay clean
    tester.set_cols(Some(20));
    let result = tester.render_clear().unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~");
    assert_eq!(tester.render_clear(), None);

    let result = tester.render("next").unwrap();
    assert_eq!(result, "~MOVE0~next~MOVE0~");
  }

  #[test]
  fn redraws_on_resize_without_redundant_trailing_clear() {
    let mut tester = Tester::new();
    let result = tester.render("123456").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~123456~MOVE0~");

    // narrowing redraws even when re-wrapped last_lines matches new_lines
    tester.set_cols(Some(3));
    let result = tester.render("123456").unwrap();
    assert_eq!(result, "~MOVE0~~CUP1~~CLEAR_CDOWN~123\r\n456~MOVE0~");

    // widening shrinks line count: CLEAR_CDOWN clears below without CDOWN1/CUP1
    tester.set_cols(Some(10));
    let result = tester.render("123456").unwrap();
    assert_eq!(result, "~MOVE0~~CUP1~~CLEAR_CDOWN~123456~MOVE0~");

    // shrinking rows redraws visible window
    tester.set_rows(Some(2));
    let result = tester.render("a\nb\nc").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~b\r\nc~MOVE0~");
  }

  #[test]
  fn resize_preserves_control_only_lines_and_handles_narrow_wide_chars() {
    let mut tester = Tester::new();
    tester.set_cols(None);
    tester.set_rows(None);
    let result = tester.render("a\n\t\nb").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~a\r\n\t\r\nb~MOVE0~");

    // resizing from cols: None to Some must still account for all 3 lines
    tester.set_cols(Some(10));
    let result = tester.render_clear().unwrap();
    assert_eq!(result, "~MOVE0~~CUP2~~CLEAR_CDOWN~");

    // wide char (even with leading zero-width char) resized to cols: 1 must not
    // emit a phantom leading blank line
    tester.set_cols(Some(10));
    tester.render("\u{200b}あ").unwrap();
    tester.set_cols(Some(1));
    let result = tester.render_clear().unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~");

    // unterminated OSC on one line must not swallow later lines on resize
    tester.set_cols(Some(10));
    tester.render("\x1b]0;title\na\nb").unwrap();
    tester.set_cols(Some(20));
    let result = tester.render_clear().unwrap();
    assert_eq!(result, "~MOVE0~~CUP2~~CLEAR_CDOWN~");
  }

  #[test]
  fn handles_zero_rows_consistently() {
    let mut tester = Tester::new();
    tester.set_rows(Some(0));
    assert_eq!(tester.render("hello"), None);
    assert_eq!(tester.render_clear(), None);

    tester.set_rows(Some(5));
    let result = tester.render("a\nb").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~a\r\nb~MOVE0~");

    tester.set_rows(Some(0));
    assert_eq!(tester.render("a\nb"), None);

    // clear at rows: 0 updates last_size so returning to non-zero rows clears
    tester.set_rows(Some(5));
    tester.render("hello").unwrap();
    tester.set_rows(Some(0));
    assert_eq!(tester.render_clear(), None);
    tester.set_rows(Some(5));
    let result = tester.render("x").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~x~MOVE0~");
  }

  #[test]
  fn does_not_emit_clear_until_newline_at_full_terminal_width() {
    let size = ConsoleSize {
      cols: Some(1),
      rows: Some(5),
    };
    let mut s = ConsoleStaticText::new(move || size);
    // line 1 has width-2 char overflowing 1-col terminal, then width-1 char
    s.render_with_size("aあ", size).unwrap();
    let result = s.render_with_size("ab", size).unwrap();
    assert!(!result.contains(VTS_CLEAR_UNTIL_NEWLINE));
  }

  #[test]
  fn strips_trailing_crlf_without_leaking_cr() {
    let mut tester = Tester::new();
    tester.render("0123456789").unwrap();
    let result = tester.render("hi\r\n").unwrap();
    assert_eq!(result, "~MOVE0~hi~CLEAR_UNTIL_NEWLINE~~MOVE0~");

    let mut tester = Tester::new();
    let result = tester.render("a\r\nb\r\n").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~a\r\nb~MOVE0~");

    // cols: None also strips trailing CRLF
    let mut tester = Tester::new();
    tester.set_cols(None);
    let result = tester.render("hi\r\n").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~hi~MOVE0~");

    // lone trailing \r without \n is preserved
    let mut tester = Tester::new();
    let result = tester.render("hi\r").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~hi\r~MOVE0~");
  }

  #[test]
  fn counts_cursor_right_escape_width_in_long_words() {
    let mut tester = Tester::new();
    // 11 visible columns ("abcde fghij") must wrap at 10 cols
    let result = tester.render("abcde\x1b[1Cfghij").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~abcde\x1b[1Cfghi\r\nj~MOVE0~");

    // 7 visible columns ("01234 5") followed by 6-col text must clear col 6
    let mut tester = Tester::new();
    tester.render("01234\x1b[1C5").unwrap();
    let result = tester.render("abcdef").unwrap();
    assert_eq!(result, "~MOVE0~abcdef~CLEAR_UNTIL_NEWLINE~~MOVE0~");
  }

  #[test]
  fn hanging_indent_clamps_and_wraps_words_by_remaining_width() {
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(10),
    };
    let mut s = ConsoleStaticText::new(move || size);

    // indent >= cols falls back to 0 instead of overflowing every line
    let items = [TextItem::with_hanging_indent("0123456789abc", 10)];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}0123456789\r\nabc{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // indent = 4 leaves 6 cols: short word "dd" wraps without splitting
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent("aa bb cc dd", 4)];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}aa bb cc\r\n    dd{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );
  }

  #[test]
  fn narrow_width_wide_chars_combining_marks_and_leading_whitespace() {
    // cols == 0 and wide chars at cols == 1 must not emit a leading blank line
    let mut tester = Tester::new();
    tester.set_cols(Some(0));
    let result = tester.render("ab").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~a\r\nb~MOVE0~");

    let mut tester = Tester::new();
    tester.set_cols(Some(1));
    let result = tester.render("あい").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~あ\r\nい~MOVE0~");

    // combining mark must stay attached to its base char even when overflowing
    let size = ConsoleSize {
      cols: Some(4),
      rows: Some(10),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent("0123日\u{0301}a", 3)];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}0123\r\n   日\u{0301}\r\n   a{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // leading whitespace wider than line must not emit a phantom blank line
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(10),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent("         hi", 2)];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}hi{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );
  }

  #[test]
  fn long_word_does_not_leak_trailing_space_or_strand_leading_escapes() {
    // wide CJK long word must not leave a trailing space on the previous line
    let mut tester = Tester::new();
    let result = tester.render("01234567 あいう").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~01234567\r\nあいう~MOVE0~");

    // opening ANSI escape stays attached to the wrapped word on the next line
    let mut tester = Tester::new();
    let result = tester.render("012345678 \x1b[41mabcdef\x1b[0m").unwrap();
    assert_eq!(
      result,
      "~MOVE0~~CLEAR_CDOWN~012345678\r\n\x1b[41mabcdef\x1b[0m~MOVE0~"
    );

    // zero-width ANSI-only word after trailing space does not wrap to new line
    let mut tester = Tester::new();
    let result = tester.render("0123456789 \x1b[0m").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~0123456789\x1b[0m~MOVE0~");

    // dropped whitespace gaps split into multiple segments and coalesce after
    let mut tester = Tester::new();
    let result = tester.render("0123456789 \x1b[0m \x1b[1m").unwrap();
    assert_eq!(
      result,
      "~MOVE0~~CLEAR_CDOWN~0123456789\x1b[0m\x1b[1m~MOVE0~"
    );
    let mut tester = Tester::new();
    let result = tester.render("\x1b[0m         ab cd").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~\x1b[0mab cd~MOVE0~");

    // ANSI escape containing spaces is not split across lines
    let mut tester = Tester::new();
    let result = tester.render("\x1b]0;hello world\x07ok").unwrap();
    assert_eq!(
      result,
      "~MOVE0~~CLEAR_CDOWN~\x1b]0;hello world\x07ok~MOVE0~"
    );
  }

  #[test]
  fn debug_impl_and_text_item_derives() {
    let item = TextItem::with_hanging_indent("hello", 2);
    assert_eq!(item.clone(), item);
    assert!(format!("{:?}", item).contains("HangingText"));

    let s = ConsoleStaticText::new(|| ConsoleSize {
      cols: Some(80),
      rows: Some(25),
    });
    let debug = format!("{:?}", s);
    assert!(debug.starts_with("ConsoleStaticText"));
    assert!(debug.contains("keep_cursor_zero_column: true"));
    assert!(debug.ends_with(".. }"));
  }

  #[test]
  fn ascii_long_word_jump_to_tail_matches_exact_wrap() {
    // 10-col, 3-row window with indent = 2 (cont_width = 8)
    // "0123456789" | "  abcdefgh" | "  ijklmnop" | "  qrstuvwx" | "  yz!"
    // last 3 lines: "  ijklmnop", "  qrstuvwx", "  yz! end"
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(3),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent(
      "0123456789abcdefghijklmnopqrstuvwxyz! end",
      2,
    )];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}  ijklmnop\r\n  qrstuvwx\r\n  yz! end{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // rows == 1 and exact multiple of cont_width (8)
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(1),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent(
      "0123456789abcdefgh12345678",
      2,
    )];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}  12345678{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // num_cont_lines == max (2) with preceding lines evicted
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(2),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent(
      "prev line 0123456789abcdefgh1234",
      2,
    )];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}  89abcdef\r\n  gh1234{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );
  }

  #[test]
  fn handles_many_visible_rows_and_resize_counts() {
    let size = ConsoleSize {
      cols: Some(20),
      rows: Some(40),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items: Vec<TextItem> = (0..40)
      .map(|i| TextItem::new_owned(format!("row {:02}", i)))
      .collect();
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert!(result.contains("row 00"));
    assert!(result.contains("row 39"));
    // steady-state identical render returns None
    assert_eq!(s.render_items_with_size(items.iter(), size), None);
    // multi-digit move-up count (40 rows -> CUP39)
    let clear = s.render_clear_with_size(size).unwrap();
    assert_eq!(
      clear,
      format!(
        "{}{}{}",
        VTS_MOVE_TO_ZERO_COL,
        vts_move_up(39),
        VTS_CLEAR_CURSOR_DOWN,
      )
    );

    // resize with ANSI \x1b[1C and non-ASCII wrapping counts rows accurately
    let mut s = ConsoleStaticText::new(|| ConsoleSize {
      cols: Some(10),
      rows: Some(10),
    });
    s.render_with_size(
      "a\x1b[1Cb\nあいう",
      ConsoleSize {
        cols: Some(10),
        rows: Some(10),
      },
    )
    .unwrap();
    // cols: 2 wraps "a b" into 2 rows and "あいう" into 3 rows -> 5 rows (CUP4)
    let clear = s
      .render_clear_with_size(ConsoleSize {
        cols: Some(2),
        rows: Some(10),
      })
      .unwrap();
    assert!(clear.contains(&vts_move_up(4)));

    // resized row count is capped at size.rows (5 rows capped to 3 -> CUP2)
    s.render_with_size(
      "a\x1b[1Cb\nあいう",
      ConsoleSize {
        cols: Some(10),
        rows: Some(10),
      },
    )
    .unwrap();
    let clear = s
      .render_clear_with_size(ConsoleSize {
        cols: Some(2),
        rows: Some(3),
      })
      .unwrap();
    assert!(clear.contains(&vts_move_up(2)));
  }

  #[test]
  fn expands_tab_stops_consistently_across_wrap_unbounded_and_resize() {
    // "a\tb" occupies 9 cols ("a" + 7 + "b"), so replacing with 4 cols clears
    let mut tester = Tester::new();
    let result = tester.render("a\tb").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~a\tb~MOVE0~");
    let result = tester.render("1234").unwrap();
    assert_eq!(result, "~MOVE0~1234~CLEAR_UNTIL_NEWLINE~~MOVE0~");

    // "a\t\tb" reaches col 16 > 10, so "b" wraps onto line 2
    let mut tester = Tester::new();
    let result = tester.render("a\t\tb").unwrap();
    assert_eq!(result, "~MOVE0~~CLEAR_CDOWN~a\r\nb~MOVE0~");

    // cols: None also expands tabs so shorter replacement emits clear-to-eol
    let mut tester = Tester::new();
    tester.set_cols(None);
    tester.render("a\tb").unwrap();
    let result = tester.render("1234").unwrap();
    assert_eq!(result, "~MOVE0~1234~CLEAR_UNTIL_NEWLINE~~MOVE0~");

    // hanging indent shifts column before tab stop (indent 4 + "a" = col 5 ->
    // tab advances 3 to col 8, "b" reaches col 9 <= 10)
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(10),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::with_hanging_indent("0123456789 a\tb", 4)];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}0123456789\r\n    a\tb{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // resize "a\tb" (9 cols) from cols: 10 to cols: 8 wraps "b" onto row 2
    let mut tester = Tester::new();
    tester.render("a\tb").unwrap();
    tester.set_cols(Some(8));
    let clear = tester.render_clear().unwrap();
    assert_eq!(clear, "~MOVE0~~CUP1~~CLEAR_CDOWN~");

    // resize "a\tb" to cols: 6 clamps tab at right margin (2 rows, not 3)
    let mut tester = Tester::new();
    tester.render("a\tb").unwrap();
    tester.set_cols(Some(6));
    let clear = tester.render_clear().unwrap();
    assert_eq!(clear, "~MOVE0~~CUP1~~CLEAR_CDOWN~");

    // ANSI-styled line with tab also wraps accurately on resize
    let mut tester = Tester::new();
    tester.render("\x1b[32ma\x1b[0m\tb").unwrap();
    tester.set_cols(Some(8));
    let clear = tester.render_clear().unwrap();
    assert_eq!(clear, "~MOVE0~~CUP1~~CLEAR_CDOWN~");

    // tab at cols: 0 does not reset count and hide subsequent wraps
    let mut tester = Tester::new();
    tester.render("a\tb").unwrap();
    tester.set_cols(Some(0));
    let clear = tester.render_clear().unwrap();
    assert_eq!(clear, "~MOVE0~~CUP1~~CLEAR_CDOWN~");
  }

  #[test]
  fn empty_text_item_occupies_a_blank_line() {
    let size = ConsoleSize {
      cols: Some(10),
      rows: Some(10),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let items = [TextItem::new("a"), TextItem::new(""), TextItem::new("b")];
    let result = s.render_items_with_size(items.iter(), size).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}a\r\n\r\nb{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // consistent under cols: None and with HangingText
    let unbounded = ConsoleSize {
      cols: None,
      rows: Some(10),
    };
    let mut s = ConsoleStaticText::new(move || unbounded);
    let items = [
      TextItem::new("a"),
      TextItem::with_hanging_indent("", 4),
      TextItem::new("b"),
    ];
    let result = s.render_items_with_size(items.iter(), unbounded).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}a\r\n\r\nb{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // respects row truncation (including rows: 0)
    let short = ConsoleSize {
      cols: Some(10),
      rows: Some(2),
    };
    let mut s = ConsoleStaticText::new(move || short);
    let items = [TextItem::new("a"), TextItem::new("b"), TextItem::new("")];
    let result = s.render_items_with_size(items.iter(), short).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}b\r\n{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    let zero_rows = ConsoleSize {
      cols: Some(10),
      rows: Some(0),
    };
    let mut s = ConsoleStaticText::new(move || zero_rows);
    assert_eq!(s.render_items_with_size(items.iter(), zero_rows), None);
  }

  #[test]
  fn carries_active_sgr_across_height_truncated_lines() {
    // multi-paragraph truncation carries active SGR to first visible line
    let size = ConsoleSize {
      cols: Some(20),
      rows: Some(2),
    };
    let mut s = ConsoleStaticText::new(move || size);
    let result = s
      .render_with_size(
        "\x1b[1m\x1b[31mline 1\nline 2\nline 3\nline 4\x1b[0m",
        size,
      )
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[1m\x1b[31mline 3\r\nline 4\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );
    // identical re-render still returns None
    assert_eq!(
      s.render_with_size(
        "\x1b[1m\x1b[31mline 1\nline 2\nline 3\nline 4\x1b[0m",
        size
      ),
      None
    );

    // changing carried-over SGR on truncated prefix triggers redraw
    let result = s
      .render_with_size(
        "\x1b[1m\x1b[32mline 1\nline 2\nline 3\nline 4\x1b[0m",
        size,
      )
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[1m\x1b[32mline 3\r\nline 4\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL,
        vts_move_up(1),
        VTS_MOVE_TO_ZERO_COL,
      )
    );

    // reset before visible window leaves no carried-over SGR
    let mut s = ConsoleStaticText::new(move || size);
    let result = s
      .render_with_size("\x1b[31mline 1\x1b[0m\nline 2\nline 3\nline 4", size)
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}line 3\r\nline 4{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // wrapped single-paragraph truncation carries SGR onto the surviving line
    let one_row = ConsoleSize {
      cols: Some(10),
      rows: Some(1),
    };
    let mut s = ConsoleStaticText::new(move || one_row);
    let result = s
      .render_with_size("\x1b[31m0123456789abcdef\x1b[0m", one_row)
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[31mabcdef\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // cols: None truncation carries active SGR too
    let unbounded = ConsoleSize {
      cols: None,
      rows: Some(1),
    };
    let mut s = ConsoleStaticText::new(move || unbounded);
    let result = s
      .render_with_size("\x1b[32mline 1\nline 2\x1b[0m", unbounded)
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[32mline 2\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // hanging indent preserves carried-over SGR before the indent
    let mut s = ConsoleStaticText::new(move || one_row);
    let items = [TextItem::with_hanging_indent(
      "\x1b[41m0123456789abcdef\x1b[0m",
      2,
    )];
    let result = s.render_items_with_size(items.iter(), one_row).unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[41m  abcdef\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    // CRLF, empty paragraph boundary, multi-byte UTF-8 wrap, and resize/clear
    let mut s = ConsoleStaticText::new(move || size);
    let result = s
      .render_with_size("\x1b[31ml1\r\n\r\nl3\x1b[0m", size)
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[31m\r\nl3\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );

    let narrow = ConsoleSize {
      cols: Some(4),
      rows: Some(1),
    };
    let mut s = ConsoleStaticText::new(move || narrow);
    let result = s
      .render_with_size("\x1b[33mあいうえ\x1b[0m", narrow)
      .unwrap();
    assert_eq!(
      result,
      format!(
        "{}{}\x1b[33mうえ\x1b[0m{}",
        VTS_MOVE_TO_ZERO_COL, VTS_CLEAR_CURSOR_DOWN, VTS_MOVE_TO_ZERO_COL,
      )
    );
    // resize to cols: 2 wraps "うえ" (4 cols) into 2 rows -> CUP1
    let clear = s
      .render_clear_with_size(ConsoleSize {
        cols: Some(2),
        rows: Some(5),
      })
      .unwrap();
    assert_eq!(
      clear,
      format!(
        "{}{}{}",
        VTS_MOVE_TO_ZERO_COL,
        vts_move_up(1),
        VTS_CLEAR_CURSOR_DOWN,
      )
    );
  }
}
