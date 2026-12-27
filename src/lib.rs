use std::borrow::Cow;
use std::io::Write;

use ansi::strip_ansi_codes;
use unicode_width::UnicodeWidthStr;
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

#[derive(Debug, PartialEq, Eq)]
struct Line {
  pub char_width: usize,
  pub text: String,
}

// A line described as a sequence of borrowed segments from the source text
// plus a hanging-indent prefix. We defer allocating the final `String` until
// we know the line will actually be displayed — items above the console
// height, or paragraphs above a tall item's visible window, never pay the
// concatenation cost.
struct PendingLine<'a> {
  indent: usize,
  segments: Vec<&'a str>,
  total_bytes: usize,
  char_width: usize,
}

impl<'a> PendingLine<'a> {
  fn new(indent: usize) -> Self {
    Self {
      indent,
      segments: Vec::new(),
      total_bytes: 0,
      char_width: indent,
    }
  }

  fn push_segment(&mut self, s: &'a str, visible_width: usize) {
    self.segments.push(s);
    self.total_bytes += s.len();
    self.char_width += visible_width;
  }

  fn into_line(self) -> Line {
    let mut text = String::with_capacity(self.indent + self.total_bytes);
    for _ in 0..self.indent {
      text.push(' ');
    }
    for seg in self.segments {
      text.push_str(seg);
    }
    Line {
      char_width: self.char_width,
      text,
    }
  }

  fn has_content(&self) -> bool {
    !self.segments.is_empty() || self.indent > 0
  }

  fn has_visible_content(&self) -> bool {
    self.char_width > self.indent
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleSize {
  pub cols: Option<u16>,
  pub rows: Option<u16>,
}

pub struct ConsoleStaticText {
  console_size: Box<dyn (Fn() -> ConsoleSize) + Send + 'static>,
  last_lines: Vec<Line>,
  last_size: Option<ConsoleSize>,
  keep_cursor_zero_column: bool,
}

impl std::fmt::Debug for ConsoleStaticText {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ConsoleStaticText")
      .field("last_lines", &self.last_lines)
      .field("last_size", &self.last_size)
      .field("keep_cursor_zero_column", &self.keep_cursor_zero_column)
      .finish_non_exhaustive()
  }
}

impl ConsoleStaticText {
  pub fn new(
    console_size: impl (Fn() -> ConsoleSize) + Send + 'static,
  ) -> Self {
    Self {
      console_size: Box::new(console_size),
      last_lines: Vec::new(),
      last_size: None,
      keep_cursor_zero_column: true,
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
    self.keep_cursor_zero_column = value;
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
    if let Some(text) = self.render_clear_with_size(size) {
      std::io::stderr().write_all(text.as_bytes())?;
    }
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
    if self.last_lines.is_empty() {
      return None;
    }
    let last_lines = self.get_last_lines(size);
    self.last_size = Some(size);
    if !last_lines.is_empty() {
      let mut text = VTS_MOVE_TO_ZERO_COL.to_string();
      let move_up_count = last_lines.len() - 1;
      if move_up_count > 0 {
        text.push_str(&vts_move_up(move_up_count));
      }
      text.push_str(VTS_CLEAR_CURSOR_DOWN);
      Some(text)
    } else {
      None
    }
  }

  pub fn eprint(&mut self, new_text: &str) -> std::io::Result<()> {
    if let Some(text) = self.render(new_text) {
      std::io::stderr().write_all(text.as_bytes())?;
    }
    Ok(())
  }

  pub fn eprint_with_size(
    &mut self,
    new_text: &str,
    size: ConsoleSize,
  ) -> std::io::Result<()> {
    if let Some(text) = self.render_with_size(new_text, size) {
      std::io::stderr().write_all(text.as_bytes())?;
    }
    Ok(())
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
    if let Some(text) = self.render_items_with_size(text_items, size) {
      std::io::stderr().write_all(text.as_bytes())?;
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
    let is_terminal_different_size = self.last_size != Some(size);
    let last_lines = self.get_last_lines(size);
    let new_lines = render_items(text_items, size);
    let result = if new_lines.is_empty() {
      None
    } else if is_terminal_different_size
      || !are_collections_equal(&last_lines, &new_lines)
    {
      let mut text = String::new();
      text.push_str(VTS_MOVE_TO_ZERO_COL);
      if last_lines.len() > 1 {
        text.push_str(&vts_move_up(last_lines.len() - 1));
      }
      if is_terminal_different_size {
        text.push_str(VTS_CLEAR_CURSOR_DOWN);
      }
      for (i, new_line) in new_lines.iter().enumerate() {
        if i > 0 {
          text.push_str("\r\n");
        }
        text.push_str(&new_line.text);
        if !is_terminal_different_size
          && size.cols.is_none_or(|w| new_line.char_width < w as usize)
          && let Some(last_line) = last_lines.get(i)
          && last_line.char_width > new_line.char_width
        {
          text.push_str(VTS_CLEAR_UNTIL_NEWLINE);
        }
      }
      if !is_terminal_different_size && last_lines.len() > new_lines.len() {
        text.push_str(&vts_move_down(1));
        text.push_str(VTS_CLEAR_CURSOR_DOWN);
        text.push_str(&vts_move_up(1));
      }
      if self.keep_cursor_zero_column {
        text.push_str(VTS_MOVE_TO_ZERO_COL);
      }
      Some(text)
    } else {
      None
    };
    self.last_lines = new_lines;
    self.last_size = Some(size);
    result
  }

  fn get_last_lines(&mut self, size: ConsoleSize) -> Vec<Line> {
    if self.last_lines.is_empty() {
      Vec::new()
    } else if self.last_size == Some(size) {
      std::mem::take(&mut self.last_lines)
    } else {
      // render each stored line with the current terminal width
      raw_render_last_items(self.last_lines.drain(..), size)
    }
  }
}

fn raw_render_last_items(
  last_lines: impl Iterator<Item = Line>,
  size: ConsoleSize,
) -> Vec<Line> {
  let mut lines = Vec::new();
  if let Some(terminal_width) = size.cols.map(|c| c as usize) {
    for raw_line in last_lines {
      let line = strip_ansi_codes(&raw_line.text);
      if line.is_empty() {
        lines.push(Line {
          char_width: 0,
          text: String::new(),
        });
        continue;
      }
      let mut count = 0;
      let mut current_line = String::new();
      for c in line.chars() {
        let width = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if width > 0 && count + width > terminal_width && count > 0 {
          lines.push(Line {
            char_width: count,
            text: current_line,
          });
          current_line = c.to_string();
          count = width;
        } else {
          count += width;
          current_line.push(c);
        }
      }
      if !current_line.is_empty() {
        lines.push(Line {
          char_width: count,
          text: current_line,
        });
      }
    }
  } else {
    for raw_line in last_lines {
      let line = strip_ansi_codes(&raw_line.text);
      lines.push(Line {
        char_width: UnicodeWidthStr::width(line.as_ref()),
        text: line.into_owned(),
      });
    }
  }
  truncate_lines_height(lines, size)
}

fn render_items<'a>(
  text_items: impl DoubleEndedIterator<Item = &'a TextItem<'a>>,
  size: ConsoleSize,
) -> Vec<Line> {
  let terminal_width = size.cols.map(|c| c as usize);
  let terminal_height = size.rows.map(|c| c as usize);

  // process items bottom-up so thousands of text items don't force
  // rendering work we'd immediately truncate away. accumulate lines
  // in reverse, stopping once we've filled the console height.
  let mut iter = text_items.rev().peekable();
  let mut rev_lines: Vec<Line> = match terminal_height {
    Some(h) if iter.peek().is_some() => Vec::with_capacity(h),
    _ => Vec::new(),
  };
  'outer: for item in iter {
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
    let remaining = terminal_height.map(|h| h - rev_lines.len());
    let pending =
      render_text_to_pending(text, indent, terminal_width, remaining);
    for pl in pending.into_iter().rev() {
      rev_lines.push(pl.into_line());
      if let Some(h) = terminal_height
        && rev_lines.len() >= h
      {
        break 'outer;
      }
    }
  }
  rev_lines.reverse();
  let lines = rev_lines;

  // ensure there's always 1 line unless height is 0
  if lines.is_empty() && terminal_height != Some(0) {
    vec![Line {
      char_width: 0,
      text: String::new(),
    }]
  } else {
    lines
  }
}

fn truncate_lines_height(mut lines: Vec<Line>, size: ConsoleSize) -> Vec<Line> {
  if let Some(terminal_height) = size.rows.map(|c| c as usize)
    && lines.len() > terminal_height
  {
    let cutoff_index = lines.len() - terminal_height;
    lines.drain(..cutoff_index);
  }
  lines
}

// Produces pending lines for a single text item, processing paragraphs
// (newline-delimited segments) bottom-up and stopping once `max_lines` is
// satisfied. This means early paragraphs of a tall item are never word-wrapped
// if they'd be truncated away anyway.
fn render_text_to_pending<'a>(
  text: &'a str,
  hanging_indent: usize,
  terminal_width: Option<usize>,
  max_lines: Option<usize>,
) -> Vec<PendingLine<'a>> {
  if text.is_empty() || max_lines == Some(0) {
    return Vec::new();
  }

  let had_trailing_lf = text.ends_with('\n');
  let paragraphs: Vec<&'a str> = text.split_terminator('\n').collect();
  // strip the '\r' of any CRLF pair while keeping a lone trailing '\r'
  let paragraph_at = |i: usize| -> &'a str {
    let p = paragraphs[i];
    if i + 1 < paragraphs.len() || had_trailing_lf {
      p.strip_suffix('\r').unwrap_or(p)
    } else {
      p
    }
  };

  match terminal_width {
    None => {
      // no wrapping — each paragraph is exactly one line
      let start =
        max_lines.map_or(0, |max| paragraphs.len().saturating_sub(max));
      (start..paragraphs.len())
        .map(|i| {
          let p = paragraph_at(i);
          let width = UnicodeWidthStr::width(strip_ansi_codes(p).as_ref());
          let mut pl = PendingLine::new(0);
          if !p.is_empty() {
            pl.push_segment(p, width);
          }
          pl
        })
        .collect()
    }
    Some(terminal_width) => {
      let mut result: Vec<PendingLine<'a>> = Vec::new();
      'outer: for i in (0..paragraphs.len()).rev() {
        let p = paragraph_at(i);
        let mut paragraph_lines =
          wrap_paragraph(p, hanging_indent, terminal_width);
        if paragraph_lines.is_empty() {
          // an empty or whitespace-only paragraph still occupies one line
          paragraph_lines.push(PendingLine::new(0));
        }
        for pl in paragraph_lines.into_iter().rev() {
          result.push(pl);
          if let Some(max) = max_lines
            && result.len() >= max
          {
            break 'outer;
          }
        }
      }
      result.reverse();
      result
    }
  }
}

fn wrap_paragraph<'a>(
  text: &'a str,
  hanging_indent: usize,
  terminal_width: usize,
) -> Vec<PendingLine<'a>> {
  let hanging_indent = if hanging_indent >= terminal_width {
    0
  } else {
    hanging_indent
  };
  let half_available_width = (terminal_width - hanging_indent) / 2;
  let mut lines: Vec<PendingLine<'a>> = Vec::new();
  let mut current_line = PendingLine::new(0);
  let mut line_width: usize = 0;
  let mut pending_whitespace: Option<&'a str> = None;

  for token in tokenize_words(text) {
    match token {
      WordToken::Word(word) => {
        let word_width =
          UnicodeWidthStr::width(strip_ansi_codes(word).as_ref());
        let is_word_longer_than_half_line = word_width > half_available_width;
        if is_word_longer_than_half_line {
          let first_width = first_visible_width(word);
          if line_width + first_width > terminal_width {
            if current_line.has_visible_content() {
              lines.push(std::mem::replace(
                &mut current_line,
                PendingLine::new(hanging_indent),
              ));
              line_width = hanging_indent;
            } else {
              line_width = current_line.char_width;
            }
            pending_whitespace = None;
          } else if let Some(ws) = pending_whitespace.take() {
            let ws_width = visible_whitespace_width(ws);
            current_line.push_segment(ws, ws_width);
          }
          // break the word at char boundaries across multiple lines,
          // preserving ANSI escapes as zero-width segments (except \x1b[1C)
          ansi::for_each_token(word, |ansi_token| {
            let chunk = &word[ansi_token.range];
            if ansi_token.is_escape {
              if chunk == "\u{1b}[1C" {
                if line_width + 1 > terminal_width
                  && current_line.has_visible_content()
                {
                  lines.push(std::mem::replace(
                    &mut current_line,
                    PendingLine::new(hanging_indent),
                  ));
                  line_width = hanging_indent;
                }
                current_line.push_segment(chunk, 1);
                line_width += 1;
              } else {
                current_line.push_segment(chunk, 0);
              }
              return;
            }
            let mut seg_start = 0;
            let mut seg_width = 0;
            let mut byte_pos = 0;
            for c in chunk.chars() {
              let c_len = c.len_utf8();
              let char_width =
                unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
              if char_width > 0
                && line_width + char_width > terminal_width
                && (seg_width > 0 || current_line.has_visible_content())
              {
                if byte_pos > seg_start {
                  current_line
                    .push_segment(&chunk[seg_start..byte_pos], seg_width);
                }
                lines.push(std::mem::replace(
                  &mut current_line,
                  PendingLine::new(hanging_indent),
                ));
                line_width = hanging_indent;
                seg_start = byte_pos;
                seg_width = 0;
              }
              line_width += char_width;
              seg_width += char_width;
              byte_pos += c_len;
            }
            if byte_pos > seg_start {
              current_line.push_segment(&chunk[seg_start..byte_pos], seg_width);
            }
          });
        } else if word_width == 0 {
          if line_width > terminal_width {
            pending_whitespace = None;
            line_width = current_line.char_width;
          } else if let Some(ws) = pending_whitespace.take() {
            let ws_width = visible_whitespace_width(ws);
            current_line.push_segment(ws, ws_width);
          }
          current_line.push_segment(word, 0);
        } else {
          if line_width + word_width > terminal_width {
            if current_line.has_visible_content() {
              lines.push(std::mem::replace(
                &mut current_line,
                PendingLine::new(hanging_indent),
              ));
              line_width = hanging_indent;
            } else {
              line_width = current_line.char_width;
            }
            pending_whitespace = None;
          }
          if let Some(ws) = pending_whitespace.take() {
            let ws_width = visible_whitespace_width(ws);
            current_line.push_segment(ws, ws_width);
          }
          current_line.push_segment(word, word_width);
          line_width += word_width;
        }
      }
      WordToken::WhiteSpace(ws) => {
        pending_whitespace = Some(ws);
        line_width += visible_whitespace_width(ws);
      }
      WordToken::LfNewLine | WordToken::CrlfNewLine => {
        // the caller splits on '\n' before invoking this function, so
        // paragraphs never contain newline tokens
        debug_assert!(false, "unexpected newline token in wrap_paragraph");
      }
    }
  }

  if current_line.has_content() {
    lines.push(current_line);
  }
  lines
}

fn first_visible_width(word: &str) -> usize {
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

fn visible_whitespace_width(s: &str) -> usize {
  s.chars()
    .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(1))
    .sum()
}

fn are_collections_equal<T: PartialEq>(a: &[T], b: &[T]) -> bool {
  a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| a == b)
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
  use crate::vts_move_down;
  use crate::vts_move_up;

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
}
