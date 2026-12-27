#[derive(PartialEq, Debug)]
pub enum WordToken<'a> {
  Word(&'a str),
  WhiteSpace(&'a str),
  LfNewLine,
  CrlfNewLine,
}

impl<'a> WordToken<'a> {
  pub fn len(&self) -> usize {
    match self {
      WordToken::Word(text) => text.len(),
      WordToken::WhiteSpace(text) => text.len(),
      WordToken::LfNewLine => 1,
      WordToken::CrlfNewLine => 2,
    }
  }
}

/// Takes a string and tokenizes it into words, whitespace runs, and newlines.
pub fn tokenize_words(text: &str) -> impl Iterator<Item = WordToken<'_>> {
  TokenIterator {
    text,
    current_index: 0,
  }
}

struct TokenIterator<'a> {
  text: &'a str,
  current_index: usize,
}

impl<'a> Iterator for TokenIterator<'a> {
  type Item = WordToken<'a>;

  fn next(&mut self) -> Option<Self::Item> {
    let remaining_text = &self.text[self.current_index..];
    if remaining_text.is_empty() {
      return None;
    }

    let bytes = remaining_text.as_bytes();
    let first_byte = bytes[0];
    let token = if first_byte < 0x80 {
      match first_byte {
        b'\n' => WordToken::LfNewLine,
        b'\r' if bytes.get(1) == Some(&b'\n') => WordToken::CrlfNewLine,
        // a lone '\r' is treated as part of a word — match find_word_boundary
        b if is_ascii_ws_non_crlf(b) => {
          let end = find_whitespace_run_end(remaining_text, 1);
          WordToken::WhiteSpace(&remaining_text[..end])
        }
        0x1b => {
          let esc_end = crate::ansi::escape_len(remaining_text);
          let end = find_word_boundary(remaining_text, esc_end)
            .unwrap_or(remaining_text.len());
          WordToken::Word(&remaining_text[..end])
        }
        _ => {
          let end = find_word_boundary(remaining_text, 1)
            .unwrap_or(remaining_text.len());
          WordToken::Word(&remaining_text[..end])
        }
      }
    } else {
      let first_char = remaining_text.chars().next().unwrap();
      let start = first_char.len_utf8();
      if first_char.is_whitespace() {
        let end = find_whitespace_run_end(remaining_text, start);
        WordToken::WhiteSpace(&remaining_text[..end])
      } else {
        let end = find_word_boundary(remaining_text, start)
          .unwrap_or(remaining_text.len());
        WordToken::Word(&remaining_text[..end])
      }
    };
    self.current_index += token.len();
    Some(token)
  }
}

#[inline]
fn is_ascii_ws_non_crlf(b: u8) -> bool {
  // u8::is_ascii_whitespace omits 0x0b (VT), which char::is_whitespace includes
  matches!(b, b' ' | b'\t' | 0x0b | 0x0c)
}

fn find_whitespace_run_end(text: &str, mut i: usize) -> usize {
  let bytes = text.as_bytes();
  while i < bytes.len() {
    let b = bytes[i];
    if is_ascii_ws_non_crlf(b) {
      i += 1;
      continue;
    }
    if b < 0x80 {
      return i;
    }
    let c = text[i..].chars().next().unwrap();
    if !c.is_whitespace() {
      return i;
    }
    i += c.len_utf8();
  }
  bytes.len()
}

fn find_word_boundary(text: &str, mut i: usize) -> Option<usize> {
  let bytes = text.as_bytes();
  while i < bytes.len() {
    let b = bytes[i];
    // non-space ASCII >= 0x21 (0x21..=0x7f) never ends a word
    if (b as i8) > 0x20 {
      i += 1;
      continue;
    }
    if b < 0x80 {
      match b {
        b' ' | b'\t' | b'\n' | 0x0b | 0x0c => return Some(i),
        b'\r' if bytes.get(i + 1) == Some(&b'\n') => return Some(i),
        0x1b => {
          i += crate::ansi::escape_len(&text[i..]);
          continue;
        }
        _ => {
          i += 1;
          continue;
        }
      }
    }
    let c = text[i..].chars().next().unwrap();
    if c.is_whitespace() {
      return Some(i);
    }
    i += c.len_utf8();
  }
  None
}

#[cfg(test)]
mod tokenize_tests {
  use super::*;

  #[test]
  fn tokenize_words_2_words() {
    let result = tokenize_words("hello world");
    assert_eq!(
      result.collect::<Vec<_>>(),
      [
        WordToken::Word("hello"),
        WordToken::WhiteSpace(" "),
        WordToken::Word("world")
      ]
    );
  }

  #[test]
  fn tokenize_words_newline() {
    let result = tokenize_words("hello\nworld\r\n\n\r\n\rtest");
    assert_eq!(
      result.collect::<Vec<_>>(),
      [
        WordToken::Word("hello"),
        WordToken::LfNewLine,
        WordToken::Word("world"),
        WordToken::CrlfNewLine,
        WordToken::LfNewLine,
        WordToken::CrlfNewLine,
        WordToken::Word("\rtest")
      ]
    );
  }

  #[test]
  fn tokenize_words_newline_spaces() {
    let result = tokenize_words("hello \n  world");
    assert_eq!(
      result.collect::<Vec<_>>(),
      [
        WordToken::Word("hello"),
        WordToken::WhiteSpace(" "),
        WordToken::LfNewLine,
        WordToken::WhiteSpace("  "),
        WordToken::Word("world")
      ]
    );
  }

  #[test]
  fn tokenize_words_tab_char() {
    let result = tokenize_words("hello\tworld");
    assert_eq!(
      result.collect::<Vec<_>>(),
      [
        WordToken::Word("hello"),
        WordToken::WhiteSpace("\t"),
        WordToken::Word("world")
      ]
    );
  }

  #[test]
  fn tokenize_words_single_word() {
    let result = tokenize_words("hello");
    assert_eq!(result.collect::<Vec<_>>(), [WordToken::Word("hello"),]);
  }

  #[test]
  fn tokenize_words_leading_trailing_whitespace() {
    let result = tokenize_words(" hello ");
    assert_eq!(
      result.collect::<Vec<_>>(),
      [
        WordToken::WhiteSpace(" "),
        WordToken::Word("hello"),
        WordToken::WhiteSpace(" ")
      ]
    );
  }

  #[test]
  fn tokenize_words_with_rune_character() {
    let result = tokenize_words("hello⌘ ⌘world");
    assert_eq!(
      result.collect::<Vec<_>>(),
      [
        WordToken::Word("hello⌘"),
        WordToken::WhiteSpace(" "),
        WordToken::Word("⌘world")
      ]
    );
  }

  #[test]
  fn tokenize_words_single_rune_character() {
    let result = tokenize_words("⌘");
    assert_eq!(result.collect::<Vec<_>>(), [WordToken::Word("⌘"),]);
  }

  #[test]
  fn tokenize_words_preserves_spaces_inside_ansi_escapes() {
    assert_eq!(
      tokenize_words("\x1b[2 qhello world").collect::<Vec<_>>(),
      [
        WordToken::Word("\x1b[2 qhello"),
        WordToken::WhiteSpace(" "),
        WordToken::Word("world"),
      ]
    );
    assert_eq!(
      tokenize_words(
        "\x1b]8;;https://example.com/a b\x07hello world\x1b]8;;\x07"
      )
      .collect::<Vec<_>>(),
      [
        WordToken::Word("\x1b]8;;https://example.com/a b\x07hello"),
        WordToken::WhiteSpace(" "),
        WordToken::Word("world\x1b]8;;\x07"),
      ]
    );
    assert_eq!(
      tokenize_words("\x1b]0;hello world\x07ok").collect::<Vec<_>>(),
      [WordToken::Word("\x1b]0;hello world\x07ok")]
    );
  }

  #[test]
  fn tokenize_words_vertical_tab_and_unicode_whitespace() {
    assert_eq!(
      tokenize_words("a\x0bb\u{3000}\u{00a0}c").collect::<Vec<_>>(),
      [
        WordToken::Word("a"),
        WordToken::WhiteSpace("\x0b"),
        WordToken::Word("b"),
        WordToken::WhiteSpace("\u{3000}\u{00a0}"),
        WordToken::Word("c"),
      ]
    );
  }
}
