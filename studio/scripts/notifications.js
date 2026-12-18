function notify(msg, isErr) {
  // The expired link's sheet says all there is to say.
  if (linkExpired) return;
  // Only a modal sheet takes the message; docked panels leave it to the toast.
  const dialog = document.querySelector("dialog:modal");
  if (dialog && msg) {
    let status = dialog.querySelector(".dialog-status");
    if (!status) {
      status = document.createElement("div");
      status.className = "dialog-status";
      status.setAttribute("role", "status");
      dialog.append(status);
      dialog.addEventListener("close", () => status.remove(), {
        once: true,
      });
    }
    status.className = isErr ? "dialog-status err" : "dialog-status";
    status.setAttribute("role", isErr ? "alert" : "status");
    status.textContent = String(msg.message || msg);
    return;
  }
  const t = $("toast");
  t.textContent = msg ? String(msg.message || msg) : "";
  t.className = isErr ? "toast err" : "toast";
  t.setAttribute("role", isErr ? "alert" : "status");
  clearTimeout(toastTimer);
  // Errors stay until dismissed or replaced; other messages fade out.
  if (msg && !isErr)
    toastTimer = setTimeout(() => {
      t.textContent = "";
    }, 6000);
}
$("toastClose").onclick = () => notify("");
// Briefly swaps a button's label (or icon state) to confirm an action.
function flashLabel(button, text) {
  const label = button.querySelector("span") || button;
  if (!button.dataset.label) button.dataset.label = label.textContent;
  label.textContent = text;
  button.classList.add("copied");
  clearTimeout(button.flashTimer);
  button.flashTimer = setTimeout(() => {
    label.textContent = button.dataset.label;
    delete button.dataset.label;
    button.classList.remove("copied");
  }, 1600);
}
async function copyText(text, button) {
  try {
    await navigator.clipboard.writeText(text);
    if (button?.classList.contains?.("icon-btn")) {
      button.classList.add("copied");
      setTimeout(() => button.classList.remove("copied"), 1600);
    } else if (button) flashLabel(button, "Copied");
    announce("Copied.");
    return true;
  } catch {
    notify("Copy failed. Select the text and copy it by hand.", true);
    return false;
  }
}
