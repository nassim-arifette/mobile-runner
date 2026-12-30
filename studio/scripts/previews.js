// Limit background work to two captures per tab. A third slot is
// available for feedback after user input or an explicit screenshot.
const previews = new Map();
let captures = 0;
let nextAdaptive = 0;
let freshTurn = true;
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
    const now = performance.now();
    let selected;
    let first = Infinity;
    let oldest = Infinity;
    let favored = false;
    for (const [capture, { due, adaptive, priority, fresh }] of previews) {
      if (priority) {
        selected = capture;
        first = 0;
        break;
      }
      if (captures >= 2) continue;
      const start = adaptive ? Math.max(nextAdaptive, due) : due;
      // Cards that an agent just used and the other cards take turns. Of each
      // kind, the card that has been due for longest goes first.
      const favor = start <= now && fresh === freshTurn;
      if (favor === favored ? due < oldest : favor) {
        selected = capture;
        first = start;
        oldest = due;
        favored = favor;
      }
    }
    if (!selected) return;
    if (first > now) return wakePreviews(first);
    // At most eight automatic starts/s in Adaptive, even on a busy grid.
    if (previews.get(selected).adaptive) {
      nextAdaptive = now + 125;
      freshTurn = !previews.get(selected).fresh;
    }
    previews.delete(selected);
    captures++;
    selected().finally(() => {
      captures--;
      wakePreviews();
    });
  }
}
