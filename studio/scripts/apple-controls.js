function xHardware(box, device) {
  const controls = xBox("x86-row"), output = xNode("div", "", "x86-copy");
  const press = (label, name, args) => {
    const tool = x86.tools.find((t) => t.name === name);
    if (!tool) return;
    const b = xButton(label, () => xRun(tool, {...args, phone:device.name}, output,b));
    controls.append(b);
  };
  const button = (label, name) => press(label,"sim_button",{name});
  const key = (label, key) => press(label,"key",{key,after:"none"});
  const family = xFamily(device.model);
  if (family === "Apple TV") {
    for (const [label, k] of [["Up","up"],["Left","left"],["Right","right"],["Down","down"]]) key(label,k);
    for (const [label,n] of [["Select","select"],["Menu","menu"],["TV","tv"],["Play / Pause","playpause"],["Siri","siri"]]) button(label,n);
  } else if (family === "Apple Watch" || family === "Apple Vision Pro") {
    button("Digital Crown","home");
    press("Turn up","sim_crown",{delta:-120,steps:1});
    press("Turn down","sim_crown",{delta:120,steps:1});
    if (family === "Apple Watch") {
      button("Side button","side");
      press("Double tap","sim_system",{action:"double_tap"});
      press("Wrist flick","sim_system",{action:"wrist_flick"});
    } else {
      press("Pinch","sim_pointer",{action:"click"});
      press("Center gaze","sim_pointer",{action:"at",x:0.5,y:0.5});
    }
  } else {
    button("Home","home"); button("Lock","lock");
    button("Volume −","voldown"); button("Volume +","volup");
    press("Rotate","sim_orientation",{rotate:"left"});
    press("Shake","sim_shake",{});
    if (device.model === "iPhone Duo") {
      for (const pose of ["closed","half-portrait","half-landscape","open"]) press(pose,"sim_fold",{pose});
    }
  }
  box.append(xNode("h3", family === "Apple TV" ? "Siri Remote" : "Hardware", "x86-label"), controls, output);
}

// The engine reports its own feature flags and GPU identifiers. Fetch
// only an expanded section, and apply a change only on explicit input.
async function xSettings(parent, device, features) {
  const container = xBox("x86-stack");
  const note = xNode("p","Reading settings…","x86-copy");
  parent.append(note, container);
  async function request(name, args = {}) {
    const result = await xRequest("call",{name,arguments:{...args,phone:device.name}});
    if (result.isError || !result.structuredContent)
      throw new Error(result.content?.[0]?.text || "No settings returned.");
    return result.structuredContent;
  }
  function failure(error) {
    note.className = "x86-copy x86-error";
    note.textContent = error.message;
  }
  function bind(input, tool, args, restore, saved, effect = "The change takes effect at the next boot.") {
    input.onchange = async () => {
      input.disabled = true;
      try {
        if (xCard(device.name)?.testing) throw new Error("Wait for the current test to finish.");
        await request(tool,args());
        saved?.();
        note.className = "x86-copy";
        note.textContent = "Saved. " + effect;
      } catch (e) {
        await restore();
        failure(e);
      } finally { input.disabled = false; }
    };
  }
  try {
    if (features) {
      const info = await request("features_list");
      note.textContent = [info.preset, "Changes take effect at the next boot."].filter(Boolean).join(" · ");
      for (const feature of info.features || []) {
        const label = xNode("label",undefined,"check-inline"), toggle = xNode("input");
        toggle.type = "checkbox";
        toggle.checked = feature.enabled;
        bind(toggle,"feature_set",() => ({id:feature.id, enabled:toggle.checked}),() => { toggle.checked = !toggle.checked; });
        label.append(toggle,xNode("span",feature.title || feature.id));
        const cost = feature.cost_mb ? feature.cost_mb + " MB " + (feature.when || "") : "";
        container.append(xBox("x86-stack",label,xNode("span",[feature.desc,cost].filter(Boolean).join(" · "),"x86-copy")));
      }
    } else {
      const info = await request("sim_gpu");
      const gpu = xNode("select");
      const options = new Map([["auto","Automatic"],["cpu","CPU"]]);
      for (const item of info.gpus || []) {
        if (item.usable && item.id) options.set(item.id,[item.name,item.driver].filter(Boolean).join(" · "));
      }
      if (info.gpu && !options.has(info.gpu)) options.set(info.gpu,info.gpu_label || info.gpu);
      xOptions(gpu,[...options],info.gpu || "auto");
      let previous = gpu.value;
      bind(gpu,"sim_gpu",() => ({gpu:gpu.value}),() => { gpu.value = previous; },() => { previous = gpu.value; });
      note.textContent = info.renders_on ? "Rendering on " + info.renders_on : "The GPU setting applies at the next boot.";
      container.append(xField("Renderer",gpu));
      if (!info.gpus?.some((g) => g.usable && g.type !== "cpu"))
        container.append(xNode("p","x86Sim finds no GPU it can use, so the CPU draws, which is slower. To set up this computer’s GPU, including one built into the processor, run mobile-runner setup x86sim --gpu in a terminal.","x86-copy"));
      // x86Sim never changes the size of a device from experimental firmware.
      if (["iPhone","iPad"].includes(xFamily(device.model)) && !device.model.endsWith("(retail)") &&
          x86.tools.some((t) => t.name === "sim_fidelity")) {
        const read = async () => (await request("sim_fidelity")).fidelity?.startsWith("fast") ? "fast" : "high";
        const detail = xNode("select");
        xOptions(detail,[["high","Full"],["fast","Reduced, draws faster"]],await read());
        let kept = detail.value;
        // x86Sim saves the choice before it tells a running device. Show what
        // it saved, also when the device does not answer.
        bind(detail,"sim_fidelity",() => ({preset:detail.value}),
          async () => { detail.value = kept = await read().catch(() => kept); },() => { kept = detail.value; },
          "A running device changes its effects now. A 3x iPhone changes its size at the next boot.");
        container.append(xField("Detail",detail,"Reduced draws a 3x iPhone at 2x with fewer transparency and motion effects."));
      }
    }
  } catch (e) { failure(e); }
}

function xControls(box, epoch) {
  const devices = x86.inventory.phones;
  if (!devices.length) {
    box.append(xNode("p", "Create a device to see its hardware, live usage and inspection tools.", "x86-copy"),
      xButton("New simulator", () => xShow("Devices"), true));
    return;
  }
  const device = xDevice() || devices[0];
  x86.selection = device.name;
  const select = xNode("select");
  xOptions(select, devices.map((d) => [d.name, [d.name,d.model].filter(Boolean).join(" · ")]), device.name);
  select.onchange = () => { x86.selection = select.value; return xShow("Controls"); };
  const stats = xBox("x86-stack");
  const screen = () => xHub({ device });
  const start = xButton(xCard(device.name) ? "Show screen" : "Start in Studio", async () => {
    const card = xCard(device.name);
    if (phone.matches) $("x86Dialog").close();
    if (card) return selectDevice(card.target, true);
    start.disabled = true;
    await startDevice("start_ios", { target: nextName("start_ios"), x86sim: device.name }, device.name);
    if (x86.epoch === epoch) await xShow("Controls");
  }, true);
  start.disabled = !xUsable(device) || starting.has(device.name);
  box.append(xField("Device", select), xBox("x86-row",start,xButton("Full screen and tools ↗",screen)), stats);
  if (!xUsable(device)) box.append(xNode("p",device.unavailable || "The runtime is missing.", "x86-copy x86-error"));
  xLive(stats,device,epoch);
  xHardware(box,device);

  function section(title, rows) {
    const list = xBox("x86-list");
    for (const [label, names] of rows) {
      const tools = names.split(" ").map((name) => x86.tools.find((t) => t.name === name)).filter(Boolean);
      const details = xNode("details", undefined, "disclosure");
      const body = xBox("x86-stack disclosure-body");
      details.append(xNode("summary", label),body);
      details.ontoggle = () => {
        if (!details.open || body.children.length) return;
        if (label === "Pair") xPair(body, device);
        if (label === "Features" && tools.some((t) => t.name === "features_list")) xSettings(body,device,true);
        if (label === "GPU" && tools.length) xSettings(body,device,false);
        if (["Sound and stream","Keyboard and mouse","Web Inspector"].includes(label))
          body.append(xButton("Open interactive view ↗",screen));
        if (!tools.length) {
          if (!body.children.length) body.append(xButton("Open device in hub ↗",screen));
          return;
        }
        const toolSelect = xNode("select"), form = xBox("x86-stack");
        xOptions(toolSelect, tools.map((t) => [t.name, xToolLabel(t.name)]));
        toolSelect.onchange = () => xToolForm(form, tools.find((t) => t.name === toolSelect.value), device);
        if (tools.length > 1) body.append(xField("Action",toolSelect));
        body.append(form);
        toolSelect.onchange();
      };
      list.append(details);
    }
    box.append(xNode("h3",title,"x86-label"),list);
  }
  section("Inspect",[
    ["Logs","app_logs sim_logverbose sim_diagnose"],
    ["Network","net_capture net_log net_request net_mock"],
    ["Accessibility","ax_inspect ax_audit ax_action snapshot"],
    ["Web Inspector","web_targets web_dom web_console web_network web_eval"],
    ["Performance","sim_processes profile_start profile_stop sim_capture sim_translator"],
  ]);
  section("Device",[
    ["Features","features_list feature_get feature_set features_preset"],
    ["GPU","sim_gpu"],
    ["Simulate","sim_ui sim_env sim_biometric sim_orientation sim_shake sim_button sim_crown sim_fold sim_gamepad sim_system sim_location sim_status_bar sim_privacy sim_push sim_memory_warning sim_pasteboard sim_locale sim_timezone sim_fidelity"],
    ["Limits","sim_limits"],
    ["Advanced","app_list app_install app_launch app_terminate app_uninstall sim_appinfo sim_pause sim_resume sim_restart sim_recover sim_saved sim_clone sim_erase sim_upgrade sim_delete sim_keychain_reset sim_getenv sim_documents sim_addmedia sim_install_app_data"],
    ["Pair","sim_pairs sim_pair sim_pair_activate sim_pair_set sim_unpair"],
  ]);
  section("This browser",[
    ["Share","share_status share_link share_start share_stop"],
    ["Sound and stream","sim_record_video sim_record_audio screenshot"],
    ["Keyboard and mouse","sim_keyboard sim_pointer key type scroll pinch drag"],
  ]);
  box.append(xButton("Browse all " + x86.tools.length + " tools", () => xShow("Tools")));
}

function xPair(body, current) {
  const iPhones = x86.inventory.phones.filter((d) => xFamily(d.model) === "iPhone" && xUsable(d));
  const watches = x86.inventory.phones.filter((d) => xFamily(d.model) === "Apple Watch" && xUsable(d));
  const tool = x86.tools.find((t) => t.name === "sim_pair");
  if (!tool || !iPhones.length || !watches.length) {
    body.append(xNode("p","Select an installed iPhone and Apple Watch to start them together. The native Pair action can also create a watch.", "x86-copy"));
    return;
  }
  const first = xNode("select"), second = xNode("select");
  xOptions(first,iPhones.map((d) => [d.name,d.name]),current.name);
  xOptions(second,watches.map((d) => [d.name,d.name]),current.name);
  const output = xNode("div", "", "x86-copy");
  const pair = xButton("Pair devices", () => {
    const args = {phone:first.value,watch:second.value,together:true,apply:false};
    confirmSheet({ title:"Pair these devices?", context:args.phone + " + " + args.watch,
      lines:["They will start together and use the new pairing at their next boot."],
      action:"Pair",run:() => xRun(tool,args,output,pair) });
  },true);
  const show = xButton("Show both in Studio", async () => {
    show.disabled = true;
    try {
      // Ordered starts let x86Sim start a companion automatically.
      for (const name of [first.value,second.value]) {
        if (!xCard(name) && !starting.has(name))
          await startDevice("start_ios", {target:nextName("start_ios"),x86sim:name},name);
      }
    } finally { show.disabled = false; }
  });
  body.append(xField("iPhone",first),xField("Apple Watch",second),xBox("x86-row",pair,show),output);
}
async function xLive(box, device, epoch) {
  if (epoch !== x86.epoch || !$("x86Dialog").open) return;
  try {
    if (document.hidden) return;
    const { phones } = await xRequest("stats");
    if (epoch !== x86.epoch) return;
    const d = phones.find((p) => p.name === device.name && (!device.id || p.id === device.id));
    if (!d) return box.replaceChildren(xNode("span","Device not found. Refresh the catalog.", "x86-copy"));
    const stat = (k,v) => {
      const field = xNode("div",k,"x86-stat");
      field.append(xNode("strong",v));
      return field;
    };
    const mb = (n) => !Number.isFinite(n) ? "—" : n < 1024 ? Math.round(n) + " MB" : (n / 1024).toFixed(1) + " GB";
    const seconds = Math.floor(d.uptime_ms / 1000);
    const since = d.uptime_ms == null ? "—" : seconds < 60 ? seconds + " s" :
      seconds < 3600 ? Math.floor(seconds/60) + " min" : Math.floor(seconds/3600) + " h " + Math.floor(seconds/60)%60 + " m";
    const spec = x86.inventory?.specs?.[device.model];
    const summary = [
      d.paused ? "Paused" : d.state,
      spec && "Model screen " + spec.width + " × " + spec.height + " px",
      d.processes != null && d.processes + " processes",
      d.gpu_buffers && "Buffers " + d.gpu_buffers,
    ];
    box.replaceChildren(xBox("x86-stats",stat("Memory",mb(d.memory_mb)),
      stat("CPU",Number.isFinite(d.cpu_pct) ? Math.round(d.cpu_pct) + "%" : "—"),stat("Up for",since)),
      xNode("div",[d.gpu_memory_mb != null && "+ " + mb(d.gpu_memory_mb) + " GPU helper",d.gpu_name || d.gpu_short].filter(Boolean).join(" · "),"x86-copy"),
      xNode("div",summary.filter(Boolean).join(" · "),"x86-copy"));
  } catch (e) {
    if (epoch === x86.epoch) box.replaceChildren(xNode("p",e.message,"x86-copy x86-error"));
  } finally {
    if (epoch === x86.epoch && $("x86Dialog").open) x86.timer = setTimeout(() => xLive(box,device,epoch),3000);
  }
}
