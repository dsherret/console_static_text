use console_static_text::ConsoleSize;
use console_static_text::ConsoleStaticText;
use console_static_text::TextItem;

fn main() {
  divan::main();
}

const COLS: u16 = 80;
const ROWS: u16 = 25;

const SIZE: ConsoleSize = ConsoleSize {
  cols: Some(COLS),
  rows: Some(ROWS),
};

// Render thousands of small text items into a 25-row console — the bottom-up
// item walk should keep work proportional to the visible window, not N.
#[divan::bench(args = [25, 100, 1_000, 10_000])]
fn many_items(bencher: divan::Bencher, n: usize) {
  let items: Vec<TextItem<'static>> = (0..n)
    .map(|i| TextItem::new_owned(format!("item line {}", i)))
    .collect();
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// Single text item with many newline-separated paragraphs — the
// paragraph-level bottom-up pass should skip wrapping for invisible ones.
#[divan::bench(args = [25, 100, 1_000, 10_000])]
fn single_item_many_paragraphs(bencher: divan::Bencher, n: usize) {
  let text = (0..n)
    .map(|i| format!("paragraph {}", i))
    .collect::<Vec<_>>()
    .join("\n");
  let items = [TextItem::new_owned(text)];
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// A single item containing one very long unbroken word. Exercises the
// long-word per-char break path; only the bottom 25 wrapped lines should
// survive, but every char above must still be examined to know where to
// break.
#[divan::bench(args = [80, 800, 8_000, 80_000])]
fn single_long_line(bencher: divan::Bencher, len: usize) {
  let text = "x".repeat(len);
  let items = [TextItem::new_owned(text)];
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// Items that need word wrapping — exercises the per-word path that previously
// allocated a `Vec<AnsiToken>` for every word.
#[divan::bench(args = [25, 100, 1_000])]
fn wrapped_items(bencher: divan::Bencher, n: usize) {
  let items: Vec<TextItem<'static>> = (0..n)
    .map(|i| {
      TextItem::new_owned(format!(
        "this is a moderately long line {} that needs wrapping at eighty columns to exercise the word wrapping path",
        i
      ))
    })
    .collect();
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// re-render identical items on an existing instance (returns None)
#[divan::bench(args = [25, 1_000])]
fn steady_state_unchanged(bencher: divan::Bencher, n: usize) {
  let items: Vec<TextItem<'static>> = (0..n)
    .map(|i| TextItem::new_owned(format!("status line {} ready", i)))
    .collect();
  let mut s = ConsoleStaticText::new(|| SIZE);
  s.render_items_with_size(items.iter(), SIZE);
  bencher.bench_local(|| {
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// alternate two frames on an existing instance to measure steady-state diffing
#[divan::bench(args = [1, 25])]
fn steady_state_changed(bencher: divan::Bencher, n: usize) {
  let frame_a: Vec<TextItem<'static>> = (0..n)
    .map(|i| {
      TextItem::new_owned(format!("task {:02}: [##########----------] 50%", i))
    })
    .collect();
  let frame_b: Vec<TextItem<'static>> = (0..n)
    .map(|i| {
      TextItem::new_owned(format!("task {:02}: [###########---------] 55%", i))
    })
    .collect();
  let mut s = ConsoleStaticText::new(|| SIZE);
  s.render_items_with_size(frame_a.iter(), SIZE);
  let mut toggle = false;
  bencher.bench_local(|| {
    toggle = !toggle;
    let items = if toggle { &frame_b } else { &frame_a };
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// wrapped items containing ANSI color escapes on every line
#[divan::bench(args = [25, 1_000])]
fn wrapped_items_ansi(bencher: divan::Bencher, n: usize) {
  let items: Vec<TextItem<'static>> = (0..n)
    .map(|i| {
      TextItem::new_owned(format!(
        "\x1b[32mDownload\x1b[0m \x1b[36mpackage-{:04}\x1b[0m \x1b[2mfrom\x1b[0m \x1b[33mregistry\x1b[0m that needs \x1b[1mword wrapping\x1b[0m at eighty columns to exercise \x1b[35mstyled\x1b[0m words",
        i
      ))
    })
    .collect();
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// long unbroken line containing embedded SGR escapes
#[divan::bench(args = [80, 800, 8_000])]
fn single_long_line_ansi(bencher: divan::Bencher, len: usize) {
  let chunk = "\x1b[32mxxxxxxxx\x1b[0m";
  let text = chunk.repeat(len / 8);
  let items = [TextItem::new_owned(text)];
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// wrapped items with hanging indentation
#[divan::bench(args = [25, 1_000])]
fn hanging_indent_wrapped(bencher: divan::Bencher, n: usize) {
  let items: Vec<TextItem<'static>> = (0..n)
    .map(|i| {
      TextItem::with_hanging_indent_owned(
        format!(
          "  option {} with a moderately long description that wraps across two lines at eighty columns",
          i
        ),
        4,
      )
    })
    .collect();
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| SIZE);
    s.render_items_with_size(divan::black_box(items.iter()), SIZE)
  });
}

// alternate terminal width to measure reflow of stored lines on resize
#[divan::bench]
fn resize_narrow_wide(bencher: divan::Bencher) {
  let items: Vec<TextItem<'static>> = (0..25)
    .map(|i| {
      TextItem::new_owned(format!(
        "line {:02} with enough text to re-wrap when narrowing to forty columns",
        i
      ))
    })
    .collect();
  let narrow = ConsoleSize {
    cols: Some(40),
    rows: Some(ROWS),
  };
  let mut s = ConsoleStaticText::new(|| SIZE);
  s.render_items_with_size(items.iter(), SIZE);
  let mut use_narrow = false;
  bencher.bench_local(|| {
    use_narrow = !use_narrow;
    let size = if use_narrow { narrow } else { SIZE };
    s.render_items_with_size(divan::black_box(items.iter()), size)
  });
}

// many paragraphs with cols: None (non-wrapping path)
#[divan::bench(args = [25, 1_000, 10_000])]
fn unbounded_cols_many_paragraphs(bencher: divan::Bencher, n: usize) {
  const UNBOUNDED_COLS_SIZE: ConsoleSize = ConsoleSize {
    cols: None,
    rows: Some(ROWS),
  };
  let text = (0..n)
    .map(|i| format!("paragraph {}", i))
    .collect::<Vec<_>>()
    .join("\n");
  let items = [TextItem::new_owned(text)];
  bencher.bench_local(|| {
    let mut s = ConsoleStaticText::new(|| UNBOUNDED_COLS_SIZE);
    s.render_items_with_size(
      divan::black_box(items.iter()),
      UNBOUNDED_COLS_SIZE,
    )
  });
}
