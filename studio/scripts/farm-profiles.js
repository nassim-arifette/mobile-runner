// Keep profile preparation separate from saved test steps and group installs.
function paintFarmPhones(selected) {
  const box = $("farmPhones");
  box.replaceChildren();
  const phones = x86.inventory?.phones || [];
  const simulator = (d) => d.kind === undefined || d.kind === "simulator";
  const available = phones.filter((d) =>
    simulator(d) && xUsable(d) && d.state === "off" && !d.paired_boot && !xCard(d.name));
  copyChoices(available);
  for (const phone of available) {
    const input = xNode("input");
    input.type = "checkbox";
    input.value = phone.name;
    input.checked = selected.includes(phone.name);
    input.onchange = refreshFarm;
    const label = xNode("label", undefined, "target-row");
    const text = xNode("span", phone.name, "target-name");
    text.title = [phone.name, phone.model, phone.os].filter(Boolean).join(" · ");
    label.append(input, text);
    box.append(label);
  }
  $("farmPhoneHint").textContent = (phones.some((d) => Object.hasOwn(d, "state")) && !available.length
    ? "No powered-off profiles available. " : "Choose powered-off test profiles. ") +
    "Apps and data stay on each profile." +
    (phones.some((d) => d.paired_boot) ? " Pairs configured to start together are excluded." : "") +
    (phones.some((d) => d.kind === "retail") ? " Retail firmware needs more memory. Start it separately in Devices." : "");
}

function farmPhones() {
  return [...$("farmPhones").querySelectorAll("input")].filter((i) => i.checked).map((i) => i.value);
}

function copyChoices(profiles) {
  $("farmClone").hidden = !x86.inventory?.supports_clone || !profiles.length;
  const options = profiles.map((d) => [d.name, d.name]);
  farmSelect("farmCloneSource", [["", "Choose a profile"], ...options], $("farmCloneSource").value);
  enableProfileCopy();
}

function enableProfileCopy() {
  const name = $("farmCloneName").value;
  const used = x86.inventory?.phones?.some((d) => d.name?.toLowerCase() === name.toLowerCase() || d.id === name);
  $("farmCloneBtn").disabled = farmState.loading || $("farmClone").hidden || !$("farmCloneSource").value ||
    !name || name !== name.trim() || /[\\/\x00-\x1f]/.test(name) || !!used;
}

$("farmCloneSource").onchange = $("farmCloneName").oninput = enableProfileCopy;
$("farmCloneName").onkeydown = (e) => {
  // This control lives in the test form. Enter must never run the test.
  if (e.key === "Enter") e.preventDefault();
};

async function loadFarmProfiles(copy) {
  if (farmState.loading || !farmState.enabled || matrixBusy || farmState.launching) return;
  const source = $("farmCloneSource").value;
  const name = $("farmCloneName").value;
  if (copy) {
    enableProfileCopy();
    if ($("farmCloneBtn").disabled) return;
  }
  farmState.loading = $("farmLoadPhones").disabled = $("farmCloneBtn").disabled = true;
  $("farmCloneName").disabled = $("farmCloneSource").disabled = true;
  const status = $("farmCloneStatus");
  status.textContent = copy ? "Copying " + source + "…" : "";
  if (!copy) $("farmPhoneHint").textContent = "Reading x86Sim…";
  let created;
  try {
    if (copy) {
      x86.stale = true;
      created = JSON.parse(await call("clone_x86sim", { source, name }));
      if (created?.name !== name || !created.id) throw new Error("Could not verify the new profile.");
      $("farmCloneName").value = "";
    }
    const inventory = JSON.parse(await call("list_x86sim", { live: true }));
    if (!Array.isArray(inventory.phones)) throw new Error("Missing x86Sim inventory.");
    xInventory(inventory);
    if (farmState.enabled && !matrixBusy && !farmState.launching) {
      // Preserve the user's explicit selection. A copy is never a new target by default.
      paintFarmPhones(farmPhones());
      refreshFarm();
    }
    if (copy) {
      const present = inventory.phones.some((d) => d.id === created.id && d.name === name);
      status.textContent = present ? "Created " + name + ". Select it above to use it." :
        "Created " + name + ". List devices again to see it.";
    }
  } catch (e) {
    const error = scrubSecrets(e.message);
    if (copy) {
      status.textContent = (created?.name === name ? "Created " + name + ". " : "") +
        error + " Check the device list before retrying.";
    } else $("farmPhoneHint").textContent = error;
  } finally {
    farmState.loading = $("farmLoadPhones").disabled = false;
    $("farmCloneName").disabled = $("farmCloneSource").disabled = false;
    enableProfileCopy();
  }
}

$("farmLoadPhones").onclick = () => loadFarmProfiles(false);
$("farmCloneBtn").onclick = () => loadFarmProfiles(true);

$("farmCheckCode").onclick = async () => {
  const button = $("farmCheckCode");
  const names = farmPhones();
  if (!farmState.enabled || button.disabled || !names.length || matrixBusy || farmState.launching) return;
  const report = $("farmCodeReport");
  const revision = farmState.revision;
  button.disabled = true;
  report.textContent = "Checking prepared code…";
  try {
    const { code_groups: groups } = JSON.parse(await call("list_x86sim", { cache_for: names }));
    if (!farmState.enabled || farmState.revision !== revision) return;
    if (!Array.isArray(groups) || !groups.length) throw new Error("The launcher did not report prepared code.");
    const lines = groups.map((group) => {
      const profiles = group.profiles.join(", ");
      if (!group.code_mib) return profiles + " · No prepared code reported.";
      return profiles + " · " + group.code_mib + " MiB of " +
        (group.profiles.length > 1 ? "matching code" : "prepared code") +
        " · " + group.current_profiles + " of " + group.profiles.length + " current." +
        (group.room_low ? " Little room left for app code." : "");
    });
    lines.push("Matching code can be reused. Measure live sessions to check actual RAM usage.");
    report.textContent = lines.join("\n");
  } catch (error) {
    if (farmState.enabled && farmState.revision === revision) report.textContent = scrubSecrets(error.message);
  } finally {
    button.disabled = false;
  }
};
