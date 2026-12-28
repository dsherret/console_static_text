use std::borrow::Cow;
use std::ops::Range;

use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsiToken {
  pub range: Range<usize>,
  pub is_escape: bool,
}

pub fn strip_ansi_codes(text: &str) -> Cow<'_, str> {
  if !has_escape_byte(text) {
    return Cow::Borrowed(text);
  }
  let mut final_text = String::with_capacity(text.len());
  for_each_token(text, |token| {
    let token_text = &text[token.range];
    if !token.is_escape {
      final_text.push_str(token_text);
    } else if token_text == "\u{1b}[1C" {
      // change a single move cursor right to a space
      final_text.push(' ');
    }
  });
  Cow::Owned(final_text)
}

/// Tokenizes the provided text into ansi escape sequences.
pub fn tokenize(text: &str) -> Vec<AnsiToken> {
  let mut tokens = Vec::new();
  for_each_token(text, |token| tokens.push(token));
  tokens
}

pub(crate) fn for_each_token(text: &str, mut f: impl FnMut(AnsiToken)) {
  let bytes = text.as_bytes();
  let mut i = 0;
  while i < bytes.len() {
    let text_start = i;
    while i < bytes.len() && !is_ground_escape_byte(bytes[i]) {
      i += 1;
    }
    if i > text_start {
      f(AnsiToken {
        range: text_start..i,
        is_escape: false,
      });
    }
    if i >= bytes.len() {
      break;
    }
    let esc_start = i;
    i += if bytes[i] == 0x1b {
      escape_len(&text[i..])
    } else {
      1
    };
    f(AnsiToken {
      range: esc_start..i,
      is_escape: true,
    });
  }
}

pub(crate) fn escape_len(text: &str) -> usize {
  let bytes = text.as_bytes();
  debug_assert!(bytes.first() == Some(&0x1b));
  let mut i = 1;
  while i < bytes.len() && bytes[i] == 0x7f {
    i += 1;
  }
  if i >= bytes.len() {
    return bytes.len();
  }
  match bytes[i] {
    b'[' => csi_len(bytes, i + 1),
    b']' => osc_len(bytes, i + 1),
    b'P' | b'X' | b'^' | b'_' => st_string_len(bytes, i + 1),
    _ => esc_seq_len(bytes, i),
  }
}

#[inline]
pub(crate) fn tab_advance(col: usize) -> usize {
  const TAB_WIDTH: usize = 8;
  TAB_WIDTH - (col % TAB_WIDTH)
}

pub(crate) fn visible_width(text: &str) -> usize {
  let bytes = text.as_bytes();
  if let Some(first_special) =
    bytes.iter().position(|&b| b.wrapping_sub(0x20) >= 0x5f)
  {
    let rest = &text[first_special..];
    if !has_escape_byte(rest) {
      return first_special + plain_char_width_at(rest, first_special);
    }
    let mut width = first_special;
    for_each_token(rest, |token| {
      let chunk = &rest[token.range];
      if !token.is_escape {
        width += plain_char_width_at(chunk, width);
      } else if chunk == "\u{1b}[1C" {
        width += 1;
      }
    });
    width
  } else {
    bytes.len()
  }
}

/// Returns `Some(width)` if the visible width of `text` is `<= max_width`, or
/// `None` as soon as the width exceeds `max_width`.
pub(crate) fn bounded_visible_width(
  text: &str,
  max_width: usize,
) -> Option<usize> {
  let bytes = text.as_bytes();
  let mut i = 0;
  let mut width = 0;
  while i < bytes.len() {
    let b = bytes[i];
    if b.wrapping_sub(0x20) < 0x5f {
      width += 1;
      if width > max_width {
        return None;
      }
      i += 1;
    } else if is_ground_escape_byte(b) {
      let len = if b == 0x1b { escape_len(&text[i..]) } else { 1 };
      if &text[i..i + len] == "\u{1b}[1C" {
        width += 1;
        if width > max_width {
          return None;
        }
      }
      i += len;
    } else if b == b'\t' {
      width += tab_advance(width);
      if width > max_width {
        return None;
      }
      i += 1;
    } else {
      let c = text[i..].chars().next().unwrap();
      width += UnicodeWidthChar::width(c).unwrap_or(0);
      if width > max_width {
        return None;
      }
      i += c.len_utf8();
    }
  }
  Some(width)
}

#[inline]
pub(crate) fn has_escape_byte(text: &str) -> bool {
  text.bytes().any(is_ground_escape_byte)
}

/// Appends the active CSI SGR sequences from `text` since the last full reset.
pub(crate) fn collect_active_sgr<'a>(text: &'a str, out: &mut Vec<&'a str>) {
  if !text.contains('\x1b') {
    return;
  }
  for_each_token(text, |token| {
    if !token.is_escape {
      return;
    }
    let esc = &text[token.range];
    let Some(params) = sgr_params(esc) else {
      return;
    };
    if params.is_empty() {
      out.clear();
      return;
    }
    let mut has_reset = false;
    let mut has_style_after_reset = false;
    let mut iter = params.split(';').peekable();
    while let Some(param) = iter.next() {
      let has_colon = param.contains(':');
      let main = param.split(':').next().unwrap_or("");
      let trimmed = main.trim_start_matches('0');
      if !has_colon && matches!(trimmed, "38" | "48" | "58") {
        has_style_after_reset = true;
        match iter.peek().map(|p| p.trim_start_matches('0')) {
          Some("5") => {
            let _ = iter.next();
            let _ = iter.next();
          }
          Some("2") => {
            let _ = iter.next();
            // ISO-8613-3 allows an optional empty colorspace id (`38;2;;R;G;B`)
            if iter.peek() == Some(&"") {
              let _ = iter.next();
            }
            let _ = iter.next();
            let _ = iter.next();
            let _ = iter.next();
          }
          _ => {}
        }
      } else if trimmed.is_empty() {
        has_reset = true;
        has_style_after_reset = false;
      } else {
        has_style_after_reset = true;
      }
    }
    if has_reset {
      out.clear();
    }
    if has_style_after_reset {
      out.push(esc);
    }
  });
}

fn sgr_params(esc: &str) -> Option<&str> {
  let bytes = esc.as_bytes();
  if bytes.len() >= 3
    && bytes[0] == 0x1b
    && bytes[1] == b'['
    && bytes[bytes.len() - 1] == b'm'
  {
    let params = &esc[2..bytes.len() - 1];
    if params
      .bytes()
      .all(|b| matches!(b, b'0'..=b'9' | b';' | b':'))
    {
      return Some(params);
    }
  }
  None
}

#[inline]
fn plain_char_width_at(text: &str, start_col: usize) -> usize {
  let mut col = start_col;
  for c in text.chars() {
    if c == '\t' {
      col += tab_advance(col);
    } else {
      col += UnicodeWidthChar::width(c).unwrap_or(0);
    }
  }
  col - start_col
}

#[inline]
fn is_ground_escape_byte(b: u8) -> bool {
  b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t')
}

fn csi_len(bytes: &[u8], mut i: usize) -> usize {
  while i < bytes.len() {
    let b = bytes[i];
    if (0x40..=0x7e).contains(&b) {
      return i + 1;
    }
    if (0x20..=0x3f).contains(&b) || b == 0x7f {
      i += 1;
      continue;
    }
    if b == 0x18 || b == 0x1a {
      return i + 1;
    }
    return i;
  }
  bytes.len()
}

fn osc_len(bytes: &[u8], mut i: usize) -> usize {
  while i < bytes.len() {
    let b = bytes[i];
    if b == 0x07 || b == 0x18 || b == 0x1a {
      return i + 1;
    }
    if b == 0x1b {
      if bytes.get(i + 1) == Some(&b'\\') {
        return i + 2;
      }
      if i + 1 == bytes.len() {
        return bytes.len();
      }
      return i;
    }
    // advance by full UTF-8 character so continuation bytes like 0x9c
    // never split a character or falsely terminate the sequence
    i += utf8_char_len(b);
  }
  bytes.len()
}

fn st_string_len(bytes: &[u8], mut i: usize) -> usize {
  while i < bytes.len() {
    let b = bytes[i];
    if b == 0x18 || b == 0x1a {
      return i + 1;
    }
    if b == 0x1b {
      if bytes.get(i + 1) == Some(&b'\\') {
        return i + 2;
      }
      if i + 1 == bytes.len() {
        return bytes.len();
      }
      return i;
    }
    i += utf8_char_len(b);
  }
  bytes.len()
}

fn esc_seq_len(bytes: &[u8], mut i: usize) -> usize {
  while i < bytes.len()
    && ((0x20..=0x2f).contains(&bytes[i]) || bytes[i] == 0x7f)
  {
    i += 1;
  }
  if i < bytes.len() {
    let b = bytes[i];
    if (0x30..=0x7e).contains(&b) || b == 0x18 || b == 0x1a {
      return i + 1;
    }
  }
  i
}

#[inline]
fn utf8_char_len(first_byte: u8) -> usize {
  if first_byte < 0x80 {
    1
  } else if first_byte < 0xe0 {
    2
  } else if first_byte < 0xf0 {
    3
  } else {
    4
  }
}

#[cfg(test)]
mod test {
  use std::borrow::Cow;

  use pretty_assertions::assert_eq;

  use super::strip_ansi_codes;
  use super::tokenize;

  #[test]
  fn should_tokenize() {
    let output = get_output("");
    assert_eq!(output, vec![]);
    let output = get_output("this is a test");
    assert_eq!(
      output,
      vec![TestToken {
        text: "this is a test".to_string(),
        is_escape: false,
      }]
    );
    let output = get_output("\x1b[mthis is \x1B[2Ka \r\n\ttest\x1b[m\x1B[2K");
    assert_eq!(
      output,
      vec![
        TestToken {
          text: "\u{1b}[m".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "this is ".to_string(),
          is_escape: false,
        },
        TestToken {
          text: "\x1B[2K".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "a \r\n\ttest".to_string(),
          is_escape: false,
        },
        TestToken {
          text: "\u{1b}[m".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "\x1B[2K".to_string(),
          is_escape: true,
        },
      ]
    );
  }

  #[test]
  fn should_handle_utf8_with_0x9c_in_dcs_apc_osc() {
    // '\u{009c}' is 2-byte [0xC2, 0x9C], '✅' is 3-byte [0xE2, 0x9C, 0x85],
    // and '\u{1C140}' is 4-byte [0xF0, 0x9C, 0x85, 0x80]; byte 0x9c must never
    // split the UTF-8 character or terminate the escape
    for input in [
      "\x1bPq\u{009c}",
      "\x1bPq\u{009c}\x1b\\ok",
      "\x1b]0;\u{009c}\x07ok",
      "\x1bPq✅",
      "\x1bPq✅\x1b\\ok",
      "\x1bPq✔✨\x1b\\done",
      "\x1b_\u{1C140}",
      "\x1b_\u{1C140}\x1b\\ok",
      "\x1b^\u{1C140}\x1b\\ok",
      "\x1bX\u{1C140}\x1b\\ok",
      "\x1b]0;title ✅\x07ok",
      "\x1b]8;;https://example.com/✅\x1b\\link\x1b]8;;\x1b\\",
      "\x1b[31✅",
      "\x1b✅",
    ] {
      let tokens = tokenize(input);
      assert_partition(input, &tokens);
      let _ = strip_ansi_codes(input);
    }

    assert_eq!(strip_ansi_codes("\x1bPq\u{009c}\x1b\\ok"), "ok");
    assert_eq!(strip_ansi_codes("\x1b]0;\u{009c}\x07ok"), "ok");
    assert_eq!(strip_ansi_codes("\x1bPq✅"), "");
    assert_eq!(strip_ansi_codes("\x1bPq✅\x1b\\ok"), "ok");
    assert_eq!(strip_ansi_codes("\x1b_\u{1C140}\x1b\\ok"), "ok");
    assert_eq!(strip_ansi_codes("\x1b]0;title ✅\x07ok"), "ok");
    assert_eq!(strip_ansi_codes("\x1b[31✅"), "✅");
    assert_eq!(strip_ansi_codes("\x1b✅"), "✅");
  }

  #[test]
  fn should_tokenize_st_terminated_osc_and_dcs_as_single_token() {
    let input = "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\";
    assert_eq!(
      get_output(input),
      vec![
        TestToken {
          text: "\x1b]8;;https://example.com\x1b\\".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "link".to_string(),
          is_escape: false,
        },
        TestToken {
          text: "\x1b]8;;\x1b\\".to_string(),
          is_escape: true,
        },
      ]
    );
    assert_eq!(strip_ansi_codes(input), "link");

    let dcs = "\x1bPqab\x1b\\after";
    assert_eq!(
      get_output(dcs),
      vec![
        TestToken {
          text: "\x1bPqab\x1b\\".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "after".to_string(),
          is_escape: false,
        },
      ]
    );
    assert_eq!(strip_ansi_codes(dcs), "after");
  }

  #[test]
  fn should_not_drop_bytes_on_malformed_or_incomplete_escapes() {
    let inputs = [
      "\x1b[0m\x1b[1?mhello",
      "foo\x1b[1?mbar",
      "hello\x1b[31",
      "\x1b[0m\x1b[31",
      "hello\x1b]0;title",
      "hello\x1b]0;title\x1b",
      "hello\x1b",
      "hello\x1b ",
      "\x1b[31\x1b[0mhello",
      "\x1b[0m\x1b[31\nm",
      "a\x1b[31\nm",
      "\x1b[31\x18hello",
    ];
    for input in inputs {
      let tokens = tokenize(input);
      assert_partition(input, &tokens);
    }

    assert_eq!(strip_ansi_codes("\x1b[0m\x1b[1?mhello"), "hello");
    assert_eq!(strip_ansi_codes("foo\x1b[1?mbar"), "foobar");
    assert_eq!(strip_ansi_codes("hello\x1b[31"), "hello");
    assert_eq!(strip_ansi_codes("\x1b[0m\x1b[31"), "");
    assert_eq!(strip_ansi_codes("hello\x1b]0;title"), "hello");
    assert_eq!(strip_ansi_codes("hello\x1b"), "hello");
    assert_eq!(strip_ansi_codes("\x1b[31\x1b[0mhello"), "hello");
    assert_eq!(strip_ansi_codes("a\x1b[31\nm"), "a\nm");
    assert_eq!(strip_ansi_codes("\x1b[31\x18hello"), "hello");
    assert_eq!(strip_ansi_codes("\x1b(\x7fBhello"), "hello");
    assert_eq!(strip_ansi_codes("\x1b\x7f7hello"), "hello");
    assert_eq!(strip_ansi_codes("\x1b\x7f[0mhello"), "hello");
  }

  #[test]
  fn should_strip_c0_controls_consistently_with_tokenize() {
    assert_eq!(strip_ansi_codes("hello\x07world"), "helloworld");
    assert_eq!(strip_ansi_codes("\x1b[0mhello\x07world"), "helloworld");
    assert_eq!(strip_ansi_codes("a\x08b\x00c"), "abc");

    // plain text (including \n, \r, \t) borrows without allocating
    assert!(matches!(
      strip_ansi_codes("plain \r\n\t text"),
      Cow::Borrowed("plain \r\n\t text")
    ));
  }

  #[test]
  fn should_convert_single_cursor_right_to_space() {
    assert_eq!(strip_ansi_codes("a\x1b[1Cb"), "a b");
    assert_eq!(strip_ansi_codes("a\x1b[2Cb"), "ab");
  }

  #[test]
  fn should_compute_visible_and_bounded_width() {
    assert_eq!(super::visible_width("hello"), 5);
    assert_eq!(super::visible_width("\x1b[32mhello\x1b[0m"), 5);
    assert_eq!(super::visible_width("a\x1b[1Cb"), 3);
    assert_eq!(super::visible_width("あいう"), 6);
    assert_eq!(super::visible_width("\x1b[31mあ\x1b[1Cい\x1b[0m"), 5);

    assert_eq!(super::bounded_visible_width("hello", 5), Some(5));
    assert_eq!(super::bounded_visible_width("hello", 4), None);
    assert_eq!(
      super::bounded_visible_width("\x1b[32mhello\x1b[0m", 5),
      Some(5)
    );
    assert_eq!(
      super::bounded_visible_width("\x1b[32mhello\x1b[0m", 4),
      None
    );
    assert_eq!(super::bounded_visible_width("a\x1b[1Cb", 3), Some(3));
    assert_eq!(super::bounded_visible_width("a\x1b[1Cb", 2), None);
    assert_eq!(super::bounded_visible_width("あいう", 6), Some(6));
    assert_eq!(super::bounded_visible_width("あいう", 5), None);
    assert_eq!(super::bounded_visible_width("a\x07b", 2), Some(2));
    assert_eq!(super::bounded_visible_width("", 0), Some(0));
    assert_eq!(super::bounded_visible_width("\x1b[31m", 0), Some(0));
    assert_eq!(super::bounded_visible_width("\x1b[1C", 0), None);
    assert_eq!(super::bounded_visible_width("a", 0), None);
    assert_eq!(super::bounded_visible_width("\r\x7f", 0), Some(0));
    assert_eq!(super::bounded_visible_width("\t\r\x7f", 7), None);
    assert_eq!(super::bounded_visible_width("\t\r\x7f", 8), Some(8));
    assert_eq!(super::bounded_visible_width("a\tb", 9), Some(9));
    assert_eq!(super::bounded_visible_width("a\tb", 8), None);
    assert_eq!(super::visible_width("\t\r\x7f"), 8);
    assert_eq!(super::visible_width("a\tb"), 9);
    assert_eq!(super::visible_width("0123456\tb"), 9);
    assert_eq!(super::visible_width("01234567\tb"), 17);
    assert_eq!(
      super::visible_width("\x1b[32ma\x1b[0m\t\x1b[31mb\x1b[0m"),
      9
    );
  }

  #[test]
  fn should_collect_active_sgr_since_last_reset() {
    fn active(s: &str) -> Vec<&str> {
      let mut out = Vec::new();
      super::collect_active_sgr(s, &mut out);
      out
    }

    assert_eq!(active("plain text"), Vec::<&str>::new());
    assert_eq!(active("\x1b[31mhello"), vec!["\x1b[31m"]);
    assert_eq!(active("\x1b[1m\x1b[31mhello"), vec!["\x1b[1m", "\x1b[31m"]);
    assert_eq!(active("\x1b[31mhello\x1b[0m"), Vec::<&str>::new());
    assert_eq!(active("\x1b[31mhello\x1b[00m"), Vec::<&str>::new());
    assert_eq!(active("\x1b[31mhello\x1b[m"), Vec::<&str>::new());
    assert_eq!(active("\x1b[31m\x1b[0;32mhi"), vec!["\x1b[0;32m"]);
    assert_eq!(active("\x1b[31m\x1b[;32mhi"), vec!["\x1b[;32m"]);
    assert_eq!(active("\x1b[31;0;32mhi"), vec!["\x1b[31;0;32m"]);
    assert_eq!(active("\x1b[31;0mhi"), Vec::<&str>::new());
    assert_eq!(active("\x1b[31m\x1b[0:0mhi"), Vec::<&str>::new());
    assert_eq!(active("\x1b[38;0mhi"), Vec::<&str>::new());
    // RGB black (0;0;0) and 256-color index 0 must not be treated as SGR reset
    assert_eq!(active("\x1b[38;2;0;0;0mhi"), vec!["\x1b[38;2;0;0;0m"]);
    assert_eq!(active("\x1b[38;2;;0;0;0mhi"), vec!["\x1b[38;2;;0;0;0m"]);
    assert_eq!(active("\x1b[38;2;;255;0;0mhi"), vec!["\x1b[38;2;;255;0;0m"]);
    assert_eq!(active("\x1b[38;02;0;0;0mhi"), vec!["\x1b[38;02;0;0;0m"]);
    assert_eq!(active("\x1b[48;5;0mhi"), vec!["\x1b[48;5;0m"]);
    assert_eq!(active("\x1b[1;38;5;0mhi"), vec!["\x1b[1;38;5;0m"]);
    assert_eq!(active("\x1b[038;05;0mhi"), vec!["\x1b[038;05;0m"]);
    assert_eq!(active("\x1b[38:2::0:0:0mhi"), vec!["\x1b[38:2::0:0:0m"]);
    assert_eq!(active("\x1b[38:2::0:0:0;0mhi"), Vec::<&str>::new());
    assert_eq!(active("\x1b[38;2;0;0;0;0mhi"), Vec::<&str>::new());
    // private CSI ending in 'm' is not SGR
    assert_eq!(active("\x1b[>4;2mhi"), Vec::<&str>::new());
  }

  #[test]
  fn should_tokenize_csi_with_space_intermediate_and_esc_sequences() {
    assert_eq!(
      get_output("\x1b[2 qhello\x1b(B\x1b7world"),
      vec![
        TestToken {
          text: "\x1b[2 q".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "hello".to_string(),
          is_escape: false,
        },
        TestToken {
          text: "\x1b(B".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "\x1b7".to_string(),
          is_escape: true,
        },
        TestToken {
          text: "world".to_string(),
          is_escape: false,
        },
      ]
    );
  }

  fn assert_partition(text: &str, tokens: &[super::AnsiToken]) {
    let mut expected_start = 0;
    for token in tokens {
      assert_eq!(token.range.start, expected_start);
      assert!(token.range.start < token.range.end);
      assert!(text.is_char_boundary(token.range.start));
      assert!(text.is_char_boundary(token.range.end));
      expected_start = token.range.end;
    }
    assert_eq!(expected_start, text.len());
  }

  #[derive(Debug, PartialEq, Eq)]
  struct TestToken {
    text: String,
    is_escape: bool,
  }

  fn get_output(text: &str) -> Vec<TestToken> {
    tokenize(text)
      .into_iter()
      .map(|t| TestToken {
        text: text[t.range].to_string(),
        is_escape: t.is_escape,
      })
      .collect()
  }
}
