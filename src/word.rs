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

    let mut chars = remaining_text.char_indices();
    let (_, first_char) = chars.next().unwrap();
    let token = match first_char {
      '\n' => WordToken::LfNewLine,
      '\r'
        if remaining_text.as_bytes().get(first_char.len_utf8())
          == Some(&b'\n') =>
      {
        WordToken::CrlfNewLine
      }
      // a lone `\r` is treated as part of a word — match find_word_boundary below
      c if c.is_whitespace() && c != '\r' => {
        let end = find_whitespace_run_end(remaining_text);
        WordToken::WhiteSpace(&remaining_text[..end])
      }
      _ => {
        let end =
          find_word_boundary(remaining_text).unwrap_or(remaining_text.len());
        WordToken::Word(&remaining_text[..end])
      }
    };
    self.current_index += token.len();
    Some(token)
  }
}

fn find_whitespace_run_end(text: &str) -> usize {
  for (index, c) in text.char_indices() {
    // newlines and lone `\r` end the whitespace run
    match c {
      '\n' => return index,
      '\r' => return index,
      c if !c.is_whitespace() => return index,
      _ => {}
    }
  }
  text.len()
}

fn find_word_boundary(text: &str) -> Option<usize> {
  let bytes = text.as_bytes();
  let mut i = 0;
  while i < bytes.len() {
    if bytes[i] == 0x1b {
      i += crate::ansi::escape_len(&text[i..]);
      continue;
    }
    let c = text[i..].chars().next().unwrap();
    match c {
      '\n' => return Some(i),
      '\r' if bytes.get(i + 1) == Some(&b'\n') => return Some(i),
      '\r' => {} // don't bother with \r only newlines... skip
      c if c.is_whitespace() => return Some(i),
      _ => {}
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
}
