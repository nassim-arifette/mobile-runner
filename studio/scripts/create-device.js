function openPair() {
  setPref("newKind", "pair");
  showNewView("pairDialog", "pair");
  openNewSheet("pairDialog");
  $("submitPair").disabled = true;
  $("pairHint").textContent = "Checking local devices…";
  $("pairBtn").focus();
  return scanDevices().then(populatePair);
}

let deviceCatalog = null;
let chosenApi = "", suggestedName = "";
const variantLabels = {
  default: "AOSP",
  google_apis: "Google APIs",
  google_apis_playstore: "Google Play Store",
  google_apis_ps16k: "Google APIs · 16 KB pages",
  google_apis_playstore_ps16k: "Google Play Store · 16 KB pages",
};
function imageVariants(image) {
  return image.variants ?? ["default", "google_apis", "google_apis_playstore"];
}
function matchingVariant(choices, wanted) {
  if (choices.includes(wanted)) return wanted;
  const family = (v) => v.replace(/_ps16k$/, "");
  return choices.find((v) => family(v) === family(wanted));
}
function apiValue(image) {
  if (image.preview) return image.api + "." + (image.api_minor || 0) + "-" + image.preview;
  return image.api_minor ? image.api + "." + image.api_minor : String(image.api);
}
async function openCreateDialog(tab = "android") {
  showNewView("createDialog", tab === "iphone" ? "iphone" : "android");
  openNewSheet("createDialog");
  $("submitCreateA").disabled = true;
  $("cApi").replaceChildren();
  $("cDownload").checked = false;
  $("cMore").open = false;
  const setTab = (t) => {
    $("tabAndroid").classList.toggle("on", t === "android");
    $("tabIphone").classList.toggle("on", t === "iphone");
    $("createAndroidForm").hidden = t !== "android";
    $("createIphoneForm").hidden = t !== "iphone";
    showNewView("createDialog", t === "iphone" ? "iphone" : "android");
    $(t === "iphone" ? "cVmSource" : "cDevice").focus();
  };
  setTab(tab);
  $("tabAndroid").onclick = () => setTab("android");
  $("tabIphone").onclick = () => setTab("iphone");
  try {
    deviceCatalog = JSON.parse(await call("device_catalog"));
    const profiles =
      (deviceCatalog.android && deviceCatalog.android.profiles) || [];
    const devSel = $("cDevice");
    devSel.replaceChildren();
    for (const p of profiles) {
      const o = document.createElement("option");
      o.value = p.id;
      o.textContent = p.oem
        ? p.oem + " " + p.name + " (" + p.id + ")"
        : p.name;
      if (p.id === "pixel_7_pro") o.selected = true;
      devSel.append(o);
    }
    const apis =
      (deviceCatalog.android && deviceCatalog.android.available_apis) ||
      [];
    const apiSel = $("cApi");
    const variant = $("cVariant");
    const download = $("cDownload");
    const stable = apis.filter((a) => !a.preview && imageVariants(a).length)
      .sort((a, b) => b.api - a.api || (b.api_minor || 0) - (a.api_minor || 0));
    // A preview always needs an explicit choice, even if it is the only
    // image installed or was chosen the last time the dialog opened.
    if (!stable.some((a) => apiValue(a) === chosenApi)) chosenApi = "";
    apiSel.replaceChildren();
    if (!stable.length && apis.length) {
      const prompt = document.createElement("option");
      prompt.value = "";
      prompt.textContent = "Choose an Android version";
      prompt.disabled = true;
      apiSel.append(prompt);
    }
    for (const a of apis) {
      const o = document.createElement("option");
      o.value = apiValue(a);
      o.disabled = !imageVariants(a).length;
      o.textContent = a.label + (a.installed_variants?.length ? " · Installed" : "");
      apiSel.append(o);
    }
    const syncImage = () => {
      const image = apis.find((a) => apiValue(a) === apiSel.value);
      if (!image) {
        $("cAndroidHint").textContent = apis.length
          ? "Select an Android version to continue."
          : "No Android versions available.";
        return;
      }
      const id = devSel.value || "pixel";
      const name = $("cName");
      if (!name.value || name.value === suggestedName) {
        suggestedName = id.replace(/[^a-zA-Z0-9._-]+/g, "_") + "_API" + apiSel.value;
        name.value = suggestedName;
      }
      const ready = !!image.installed_variants?.includes(variant.value);
      download.disabled = ready;
      download.required = !ready;
      // The download consent shows only when the image is missing.
      $("cDownloadField").hidden = download.disabled;
      let hint = ready
        ? "This system image is installed."
        : "Choose an installed image or enable the download. The Android SDK license must already be accepted.";
      if (image.preview) hint += " This is a preview release.";
      if (variant.value.endsWith("_ps16k")) hint += " This image uses 16 KB memory pages.";
      if (image.api >= 37) hint += " API " + image.api + " requires at least 4 GiB of RAM per emulator.";
      $("cAndroidHint").textContent = hint;
    };
    const selectImage = (preferInstalled = true) => {
      const wanted = variant.value;
      const preferred = apis.find((a) => apiValue(a) === chosenApi) ||
        stable.find((a) => matchingVariant(a.installed_variants || [], wanted)) ||
        stable.find((a) => a.installed_variants?.length) || stable[0];
      apiSel.value = preferred ? apiValue(preferred) : "";
      const choices = preferred ? imageVariants(preferred) : [];
      const installed = preferred?.installed_variants || [];
      variant.replaceChildren();
      for (const v of choices) {
        const o = document.createElement("option");
        o.value = v;
        o.textContent = (variantLabels[v] || v) + (installed.includes(v) ? " · Installed" : "");
        variant.append(o);
      }
      const local = choices.filter((v) => installed.includes(v));
      variant.value = (preferInstalled && matchingVariant(local, wanted)) ||
        matchingVariant(choices, wanted) ||
        choices.find((v) => installed.includes(v)) || choices[0] || "";
      variant.disabled = download.disabled = !choices.length;
      $("cDownloadField").hidden = download.disabled;
      $("submitCreateA").disabled = !choices.length || !profiles.length;
      download.checked = false;
      syncImage();
    };
    devSel.onchange = () => {
      const profile = profiles.find((p) => p.id === devSel.value);
      if (profile?.family && !["Phone","Tablet","Foldable","Resizable"].includes(profile.family)) {
        return $("browseAndroidProfiles").onclick();
      }
      syncImage();
    };
    apiSel.onchange = () => {
      chosenApi = apiSel.value;
      selectImage();
    };
    variant.onchange = () => selectImage(false);
    selectImage();

    const vmSel = $("cVmSource");
    vmSel.replaceChildren();
    const vms = deviceCatalog.vphone_vms || [];
    for (const vm of vms) {
      const o = document.createElement("option");
      o.value = vm.path;
      o.textContent = vm.name + (vm.summary ? " · " + vm.summary : "");
      vmSel.append(o);
    }
    const preSel = $("cIphonePreset");
    preSel.replaceChildren();
    for (const p of deviceCatalog.iphone_presets || []) {
      const o = document.createElement("option");
      o.value = p.width + "x" + p.height;
      o.textContent = p.label;
      preSel.append(o);
    }
  } catch (err) {
    notify(err, true);
  }
}
$("createPhoneBtn").onclick = () =>
  openCreateDialog(
    $("fBackend").value.includes("android") ? "android" : "iphone",
  );
$("cancelCreateA").onclick = $("cancelCreateI").onclick = closeNewDevice;
// A required name inside the closed "More options" must open it.
$("cName").oninvalid = () => {
  $("cMore").open = true;
};
$("createAndroidForm").onsubmit = async (e) => {
  e.preventDefault();
  const btn = $("submitCreateA");
  if (btn.disabled) return;
  const name = $("cName").value.trim();
  const device = $("cDevice").value;
  const image = deviceCatalog.android.available_apis.find((a) => apiValue(a) === $("cApi").value);
  const variant = $("cVariant").value;
  if (!image || !imageVariants(image).includes(variant) ||
      (image.preview && chosenApi !== apiValue(image))) {
    notify("Choose an available Android version and system image.", true);
    return;
  }
  btn.disabled = true;
  btn.textContent = "Creating…";
  const download = $("cDownload").checked;
  const autoStart = $("cAutoStart").checked;
  notify("Creating " + name + " (" + device + ", API " + $("cApi").value + ")…" +
    (download ? " Downloading the system image can take several minutes." : ""));
  try {
    await call("create_android_avd", {
      name,
      device,
      api: image.api,
      ...(image.api_minor ? { api_minor: image.api_minor } : {}),
      ...(image.preview ? { preview: image.preview } : {}),
      variant,
      download,
    });
    closeNewDevice();
    await scanDevices();
    // The new emulator boots with a starting tile, like any other start.
    if (autoStart)
      await startDevice("start_android", { avd: name, target: name, read_only: false }, name, name);
    else notify(name + " created. Start it from the sidebar.");
  } catch (err) {
    notify(err, true);
  } finally {
    btn.disabled = false;
    btn.textContent = "Create emulator";
  }
};
$("createIphoneForm").onsubmit = async (e) => {
  e.preventDefault();
  const btn = $("submitCreateI");
  btn.disabled = true;
  const source = $("cVmSource").value;
  const name = $("cVmName").value.trim();
  const [w, h] = $("cIphonePreset").value.split("x").map(Number);
  btn.textContent = "Creating…";
  notify("Copying iPhone VM " + name + "…");
  try {
    await call("clone_vphone", { source, name, width: w, height: h });
    closeNewDevice();
    await scanDevices();
    notify("iPhone VM " + name + " is ready to start.");
  } catch (err) {
    notify(err, true);
  } finally {
    btn.disabled = false;
    btn.textContent = "Create copy";
  }
};
