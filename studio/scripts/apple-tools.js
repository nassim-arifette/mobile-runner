// Build forms from the running engine so extensions and newer releases
// retain their own schemas, defaults, required fields and documentation.
function xToolLabel(name) {
  const labels = {
    ax_audit:"Audit", ax_inspect:"Inspect element", ax_action:"Perform action", app_logs:"Application logs",
    sim_gpu:"Graphics processor", sim_ui:"Appearance and text", sim_processes:"Processes", sim_pair:"Pair iPhone and Watch",
    sim_pairs:"List pairs", sim_crown:"Digital Crown", sim_fold:"Hinge", sim_pointer:"Pointer", sim_button:"Hardware button",
    sim_limits:"Resource limits", features_list:"List features", sim_privacy:"Permissions", web_eval:"Run JavaScript",
  };
  const text = name.replace(/^(sim|ax|web|net)_/, "").replaceAll("_", " ");
  return labels[name] || text.charAt(0).toUpperCase() + text.slice(1);
}
function xResult(box, result) {
  box.replaceChildren();
  box.className = "x86-output" + (result.isError ? " x86-error" : "");
  const parts = result.content || [];
  for (const part of parts) {
    if (part.type === "image" && ["image/png","image/jpeg","image/webp"].includes(part.mimeType)) {
      const img = xNode("img");
      img.alt = "x86Sim output";
      img.src = "data:" + part.mimeType + ";base64," + part.data;
      box.append(img);
    } else if (part.type === "text" && (result.isError || !result.structuredContent)) {
      box.append(xNode("div", part.text));
    }
  }
  if (result.structuredContent || !box.children.length)
    box.append(xNode("div", JSON.stringify(result.structuredContent ?? result, null, 2)));
}
async function xRun(tool, args, output, button) {
  const name = tool.name;
  const card = xCard(args.phone);
  if (card?.testing) {
    output.textContent = "Wait for the current test to finish.";
    return;
  }
  button.disabled = true;
  output.className = "x86-copy";
  output.textContent = "Running " + name + "…";
  try {
    let result;
    // Use Studio's session for lifecycle changes, including its policy
    // to leave devices that were already running attached on disconnect.
    if (card && ["sim_pause","sim_resume"].includes(name)) {
      const pause = name === "sim_pause";
      const reply = JSON.parse(await call(pause ? "pause_device" : "resume_device", { target: card.target }));
      card.setPaused(pause);
      result = { structuredContent: reply };
    } else {
      if (card && ["sim_delete","sim_erase","sim_stop","phone_release"].includes(name))
        throw new Error("Close this device’s Studio session before using " + name + ".");
      result = await xRequest("call", { name, arguments: args });
    }
    xResult(output, result);
    if (!result.isError && ["sim_pair","sim_add_device","sim_delete","sim_clone","sim_upgrade","runtime_delete","sim_saved"].includes(name)) {
      x86.stale = true;
      if ($("x86Dialog").open) xMessage("Device inventory changed. Refresh to see the latest devices and runtimes.");
    }
  } catch (e) {
    output.className = "x86-copy x86-error";
    output.textContent = e.message;
  } finally { button.disabled = false; }
}
function xToolForm(parent, tool, device) {
  const schema = tool.inputSchema || {}, required = schema.required || [];
  const form = xNode("form", undefined, "x86-stack");
  const fields = xBox("x86-stack"), inputs = [];
  const output = xNode("div", "", "x86-copy");
  output.setAttribute("role", "status");
  const raw = xNode("textarea");
  raw.spellcheck = false;
  const jsonField = xField("JSON arguments", raw);
  jsonField.hidden = true;
  const locked = device && schema.properties?.phone && tool.name !== "sim_pair";
  const read = (partial = false) => {
    const values = Object.create(null);
    for (const [k,v,input] of inputs) {
      if (input.value === "") {
        if (!partial && required.includes(k)) throw new Error("Enter " + k + ".");
        continue;
      }
      const text = input.value;
      if (v.type === "boolean") values[k] = text === "true";
      else if (v.type === "number" || v.type === "integer") {
        const number = Number(text);
        if (!Number.isFinite(number) || (v.type === "integer" && !Number.isInteger(number))) throw new Error("Invalid " + k + ".");
        values[k] = number;
      } else if (v.type === "string" || v.enum) values[k] = text;
      else {
        try { values[k] = JSON.parse(text); }
        catch { throw new Error("Enter valid JSON for " + k + "."); }
      }
    }
    return values;
  };
  for (const [key, spec] of Object.entries(schema.properties || {})) {
    if (locked && key === "phone") continue;
    let input;
    if (spec.enum || spec.type === "boolean") {
      input = xNode("select");
      const options = spec.enum || ["true","false"];
      xOptions(input, [["", required.includes(key) ? "Choose…" : "Default"], ...options.map((opt) => [String(opt), String(opt)])]);
    } else if (["number","integer","string"].includes(spec.type)) {
      input = xNode("input");
      if (spec.type !== "string") {
        input.type = "number";
        input.step = spec.type === "integer" ? "1" : "any";
        if (spec.minimum !== undefined) input.min = String(spec.minimum);
        if (spec.maximum !== undefined) input.max = String(spec.maximum);
      } else if (key === "phone" && xDevice() &&
          (tool.name !== "sim_pair" || xFamily(xDevice().model) === "iPhone")) input.value = x86.selection;
    } else {
      input = xNode("textarea");
      input.placeholder = spec.type === "array" ? "[]" : "{}";
    }
    input.name = key;
    input.autocomplete = "off";
    input.spellcheck = false;
    input.required = required.includes(key);
    inputs.push([key, spec, input]);
    fields.append(xField(key.replaceAll("_"," ") + (input.required ? " *" : ""), input, spec.description));
  }
  const mode = xButton("Edit JSON", () => {
    try {
      if (jsonField.hidden) {
        raw.value = JSON.stringify(read(true), null, 2);
      } else {
        const args = JSON.parse(raw.value);
        if (!isRecord(args)) throw new Error("Enter a JSON object.");
        if (Object.keys(args).some((k) => !inputs.some(([key]) => k === key)))
          throw new Error("Some keys have no form field. Run this tool in JSON mode or remove those keys.");
        for (const [key, spec, input] of inputs) {
          if (!Object.hasOwn(args, key)) input.value = "";
          else input.value = spec.enum || ["string","boolean","number","integer"].includes(spec.type)
            ? String(args[key]) : JSON.stringify(args[key]);
        }
      }
    } catch (e) {
      output.className = "x86-copy x86-error";
      output.textContent = e.message;
      return;
    }
    output.textContent = "";
    fields.hidden = !fields.hidden;
    jsonField.hidden = !fields.hidden;
    for (const [, ,input] of inputs) input.disabled = fields.hidden;
    mode.textContent = fields.hidden ? "Use form" : "Edit JSON";
  });
  const run = xButton("Run", null, true);
  run.type = "submit";
  form.onsubmit = (event) => {
    event.preventDefault();
    if (run.disabled) return;
    try {
      const args = fields.hidden ? JSON.parse(raw.value) : read();
      if (!isRecord(args)) throw new Error("Enter a JSON object.");
      if (locked) args.phone = device.name;
      const execute = () => xRun(tool, args, output, run);
      const name = tool.name;
      if (tool.annotations?.destructiveHint || /^(share_(start|link|stop)|dev_(ship|setup|device)|sim_(delete|pair.*|unpair|erase|saved|keychain_reset|upgrade|restart|stop)|app_uninstall|runtime_delete|phone_release|batch)$/.test(name)) {
        const warning = name.startsWith("share_") ? "This can change who can view or control the simulator. Check the link, role and expiry." :
          name === "dev_ship" ? "This can sign, upload or publish a build. Review the destination, Apple SDK terms and account first." :
          "Review the selected devices and options. This can change or remove data or interrupt a running session.";
        return confirmSheet({ title:"Run " + name + "?", context:args.phone || "x86Sim", lines:[warning], action:"Run", run:execute });
      }
      return execute();
    } catch (e) {
      output.className = "x86-copy x86-error";
      output.textContent = e.message;
    }
  };
  form.append(xNode("p", tool.description || tool.name, "x86-copy"), fields, jsonField,
    xBox("x86-row", run, mode), output);
  parent.replaceChildren(form);
}

function xAllTools(box) {
  const search = xNode("input"), list = xNode("select"), form = xBox("x86-stack");
  search.type = "search";
  search.placeholder = "Search tools or descriptions";
  const render = () => {
    const tool = x86.tools.find((t) => t.name === list.value);
    if (tool) xToolForm(form, tool);
    else form.replaceChildren(xNode("p", "No tools match.", "x86-copy"));
  };
  search.oninput = () => {
    const q = search.value.toLowerCase().trim();
    const matches = x86.tools.filter((t) => (t.name + " " + t.description).toLowerCase().includes(q))
      .sort((a,b) => Number(b.name.startsWith(q)) - Number(a.name.startsWith(q)) || a.name.localeCompare(b.name));
    xOptions(list, matches.map((t) => [t.name,t.name]), q ? undefined : "sim_devices");
    render();
  };
  list.onchange = render;
  search.oninput();
  box.append(xNode("h3", x86.tools.length + " native tools", "x86-label"),
    xNode("p", "Direct access to this x86Sim installation. These tools can act outside Studio sessions. Use Linux paths, including in WSL.", "x86-copy"),
    xField("Search", search), xField("Tool", list), form, xNode("h3", "Native agent connection", "x86-label"),
    xNode("p", "Run a separate MCP server with the engine’s full permissions. Studio’s manual control applies only to joined agents.", "x86-copy"),
    xNode("code", "mobile-runner x86sim mcp", "x86-output"),
    xButton("Copy MCP configuration", async () => {
      try {
        const cfg = await (await authFetch("/mcp-config")).json();
        const command = cfg.mcpServers["mobile-runner"].command;
        await copyText(JSON.stringify({mcpServers:{x86sim:{command,args:["x86sim","mcp"]}}}, null, 2));
      } catch (e) { xMessage(e.message,true); }
    }));
}
