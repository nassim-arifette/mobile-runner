// Limit background work to two captures per tab. A third slot is
// available for feedback after user input or an explicit screenshot.
const previews = new Map();
let captures = 0;
let nextAdaptive = 0;
let previewTimer;
let nextPump = Infinity;
function wakePreviews(due = 0) {
  if (due >= nextPump || linkExpired) return;
  clearTimeout(previewTimer);
  nextPump = due;
  previewTimer = setTimeout(
    pumpPreviews,
    Math.max(0, Math.ceil(due - performance.now())),
  );
}
function pumpPreviews() {
  nextPump = Infinity;
  while (captures < 3 && previews.size) {
    let selected;
    let first = Infinity;
    for (const [capture, { due, adaptive, priority }] of previews) {
      if (priority) {
        selected = capture;
        first = 0;
        break;
      }
      if (captures >= 2) continue;
      const start = adaptive ? Math.max(nextAdaptive, due) : due;
      if (start < first) {
        selected = capture;
        first = start;
      }
    }
    if (!selected) return;
    const now = performance.now();
    if (first > now) return wakePreviews(first);
    // At most eight automatic starts/s in Adaptive, even on a busy grid.
    if (previews.get(selected).adaptive) nextAdaptive = now + 125;
    previews.delete(selected);
    captures++;
    selected().finally(() => {
      captures--;
      wakePreviews();
    });
  }
}
