// @ts-check
// Text from a model, a file or a program may hold characters that nobody sees
// or that change the direction of what is around them. Whoever decides sees
// them as \u{…}, as in the terminal. The set is that of `text::visible` in
// crates/core; a test in crates/app/src/web/mod.rs compares the two.
const UNSEEN =
  /[\u{0}-\u{8}\u{b}-\u{1f}\u{7f}-\u{a0}\u{ad}\u{34f}\u{61c}\u{115f}\u{1160}\u{1680}\u{17b4}\u{17b5}\u{180b}-\u{180f}\u{2000}-\u{200f}\u{2028}-\u{202f}\u{205f}-\u{206f}\u{2800}\u{3000}\u{3164}\u{fe00}-\u{fe0f}\u{feff}\u{ffa0}\u{fff0}-\u{fffb}\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0000}-\u{e0fff}]/gu;
// So much emptiness moves what follows out of sight, as `text::gap` says. A
// line of a diff is empty with its sign, too.
const COLUMNS = 100;
const EMPTY = /^([-+]?)[ \t]*\n(?:\1[ \t]*\n){5,}/gm;
/** @param {unknown} text */
export function seen(text) {
  return String(text ?? "")
    .replace(UNSEEN, (c) => "\\u{" + c.codePointAt(0)?.toString(16) + "}")
    .replace(/[ \t]+/g, (run) => {
      const columns = run.length + 3 * (run.split("\t").length - 1);
      return columns > COLUMNS ? ` [${run.length} spaces] ` : run;
    })
    .replace(EMPTY, (run, sign) => `${sign}⏎ [${run.split("\n").length - 1} empty lines]\n`);
}
