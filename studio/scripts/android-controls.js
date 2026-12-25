async function androidControls(box,epoch) {
  const active=[...cards.values()].filter((c)=>c.engine==="Android");
  if (!active.length) {
    box.append(droidNote("Start an emulator or connect a device to use Android controls."),
      xButton("Launch or connect",()=>showAndroidView("Launch",true),true));
    return;
  }
  const c=active.find((v)=>v.target===droid.target) || active[0];
  droid.target=c.target;
  const select=droidSelect(active.map((d)=>[d.target,displayName(d)+" · "+(d.serial || d.target)]),c.target);
  select.onchange=()=>{droid.target=select.value;return showAndroidView("Controls");};
  const stats=xBox("x86-stack");
  const valid=()=>epoch===droid.epoch && $("androidDialog").open && cards.get(c.target)===c;
  const pause=xButton(c.paused?"Resume":"Pause",async()=>{
    if (!valid() || c.testing) return;
    const paused=!c.paused;
    pause.disabled=true;
    try {
      await call(paused?"pause_device":"resume_device",{target:c.target});
      c.setPaused(paused);
      renderCatalog();
      if (valid()) return showAndroidView("Controls");
    } catch(e) {droidMessage(e.message,true);}
    finally {pause.disabled=false;}
  });
  const row=xBox("x86-row",xButton("Show screen",()=>selectDevice(c.target,true)),xButton("Device logs",()=>openLogs(c.target)));
  if (c.serial?.startsWith("emulator-")) row.append(pause);
  box.append(xField("Android device",select),row,stats);
  if (c.paused) {stats.append(droidNote("Paused. Resume to use controls."));return;}
  if (c.testing) {stats.append(droidNote("A test is running. Refresh after it finishes."));return;}
  const response=JSON.parse(await call("android_action",{target:c.target,action:"list"}));
  if (!valid()) return;
  const {actions,emulator}=response;
  const family=response.family || discovered.avdDetails?.[c.profile]?.family;
  $("androidSummary").textContent=actions.length+" controls · "+(family || (emulator?"Emulator":"Device"));
  androidSamples(stats,c,valid);
  async function send(action,value,output,button) {
    if (!valid()) return;
    if (c.testing || c.paused) {
      output.textContent=c.paused?"Resume this device first.":"Wait for the current test to finish.";
      return;
    }
    output.className="x86-copy";
    output.textContent="Running…";
    button.disabled=true;
    try {
      const args={target:c.target,action};
      if (action==="trim_memory") {
        if (!Number.isSafeInteger(c.session) || c.session<1)
          throw new Error("Refresh the device list before trimming memory.");
        args.session=c.session;
      }
      if (value) args.value=value;
      const result=JSON.parse(await call("android_action",args));
      if (!valid()) return;
      output.className="x86-output";
      output.textContent=result.output || "Done";
      if (action==="trim_memory") return;
      c.requestPreview?.();
      c.onInteract?.();
    } catch(e) {
      output.className="x86-copy x86-error";
      output.textContent=e.message;
    } finally { button.disabled=false; }
  }
  const keys=xBox("x86-row"), feedback=droidNote("");
  const press=(title,action,value="")=>{
    const button=xButton(title,()=>send(action,value,feedback,button));
    keys.append(button);
  };
  for (const [title,value] of [["←","DPAD_LEFT"],["↑","DPAD_UP"],["Select","DPAD_CENTER"],["↓","DPAD_DOWN"],["→","DPAD_RIGHT"],
    ["Back","BACK"],["Home","HOME"],["Volume −","VOLUME_DOWN"],["Volume +","VOLUME_UP"],["Power","POWER"]]) press(title,"key",value);
  if (family==="Wear OS") {
    press("Crown up","rotary","1");press("Crown down","rotary","-1");
    press("Primary button","key","STEM_PRIMARY");press("Side button","key","STEM_1");
  } else if (family==="TV") {
    press("Play / Pause","key","MEDIA_PLAY_PAUSE");press("Input","key","TV_INPUT");
    press("Channel −","key","CHANNEL_DOWN");press("Channel +","key","CHANNEL_UP");
  } else if (family==="Automotive") {
    press("Next track","key","MEDIA_NEXT");press("Previous track","key","MEDIA_PREVIOUS");
    press("Play / Pause","key","MEDIA_PLAY_PAUSE");
  }
  if (emulator && !["TV","Wear OS","Automotive"].includes(family)) press("Rotate","rotate");
  if (emulator && family==="Foldable") {press("Fold","fold");press("Unfold","unfold");}
  box.append(droidHeading(family==="TV"?"TV remote":family==="Wear OS"?"Watch controls":"Hardware and remote"),keys,feedback);
  function group(heading,sections) {
    const list=xBox("x86-list");
    for (const label of sections) {
      const options=actions.filter((v)=>v.section===label);
      const fold=xNode("details",undefined,"disclosure"), body=xBox("x86-stack disclosure-body");
      fold.append(xNode("summary",label),body);
      fold.ontoggle=()=>{
        if (!fold.open || body.children.length) return;
        if (label==="Logs") body.append(xButton("Open logcat",()=>openLogs(c.target)));
        if (label==="Accessibility") body.append(xButton("Inspect on screen",()=>{selectDevice(c.target,true);c.toggleInspect();}));
        if (label==="Web Inspector") {
          const addr="chrome://inspect/#devices";
          const copy=xButton("Copy Chrome inspector address",()=>copyText(addr,copy).catch((e)=>droidMessage(e.message,true)));
          body.append(droidNote("Open "+addr+" in Chrome to inspect a debuggable WebView or browser tab."),copy);
        }
        if (label==="Limits" || label==="GPU")
          body.append(xButton("Change settings for next launch",()=>{droid.avd=c.profile;return showAndroidView("Launch");}));
        if (label==="Pair") androidCompanion(body,c,valid);
        if (label==="Share") androidShare(body,c,valid);
        if (label==="Sound and stream") androidStream(body,c,valid);
        if (!options.length) return;
        const picker=droidSelect(options.map((v)=>[v.action,v.title]));
        const form=xBox("x86-stack");
        picker.onchange=()=>{
          const item=options.find((v)=>v.action===picker.value);
          form.replaceChildren();
          let input;
          if (item.input) {
            input=item.input.includes("|")?droidSelect(item.input.split("|")):xNode("input");
            input.autocomplete="off";
            input.spellcheck=false;
            form.append(xField(item.input.includes("|")?"Value":item.input,input));
          }
          const output=droidNote("");
          output.setAttribute("role","status");
          const run=xButton("Run",()=>{
            const value=input?.value || "";
            const execute=()=>send(item.action,value,output,run);
            if (["load_snapshot","save_snapshot","force_stop","resolution","density"].includes(item.action)) {
              return confirmSheet({title:item.title+"?",context:displayName(c)+" · "+value,
                lines:["This can replace saved state, interrupt an app or change the device display."],action:"Run",run:execute});
            }
            return execute();
          },true);
          form.append(run,output);
        };
        body.append(xField("Action",picker),form);
        picker.onchange();
      };
      list.append(fold);
    }
    box.append(droidHeading(heading),list);
  }
  group("Inspect",["Logs","Network","Accessibility","Web Inspector","Performance"]);
  const sections=["Hardware","Features","GPU","Simulate","Limits","Advanced","Pair"];
  if (actions.some((a)=>a.action==="trim_memory")) sections.push("Host memory");
  group("Device",sections);
  group("This browser",["Share","Sound and stream","Keyboard and mouse"]);
}
async function androidSamples(box,c,valid) {
  if (!valid()) return;
  try {
    if (document.hidden || c.testing) return;
    if (c.paused) return box.replaceChildren(droidNote("Device paused."));
    const d=JSON.parse(await call("android_stats",{target:c.target}));
    if (!valid()) return;
    if (d.paused) return box.replaceChildren(droidNote("Device paused."));
    const field=(title,text)=>{
      const cell=xNode("div",title,"x86-stat");
      cell.append(xNode("strong",text));
      return cell;
    };
    const mem=d.memory_mb==null?"—":d.memory_mb<1024?d.memory_mb+" MB":(d.memory_mb/1024).toFixed(1)+" GB";
    const up=d.uptime==null?"—":d.uptime<60?d.uptime+" s":d.uptime<3600?Math.floor(d.uptime/60)+" min":
      Math.floor(d.uptime/3600)+" h "+Math.floor(d.uptime/60)%60+" m";
    box.replaceChildren(xBox("x86-stats",field("Memory",mem),field("CPU",d.cpu_pct==null?"—":Math.round(d.cpu_pct)+"%"),field("Up for",up)),
      droidNote([d.screen && d.screen+" px", d.processes!=null && d.processes+" processes",d.battery!=null && d.battery+"% battery"].filter(Boolean).join(" · ")));
  } catch(e) {
    if (valid()) box.replaceChildren(droidNote(e.message));
  } finally {
    if (valid()) droid.timer=setTimeout(()=>androidSamples(box,c,valid),4000);
  }
}
function androidCompanion(body,c,valid) {
  body.append(droidNote("To pair Wear OS with a phone, start both devices, then choose Pair Wearable in Android Studio’s Device Manager. The assistant needs Android 11 or later and Google Play on the phone."));
  const avds=(discovered.avds || []).filter((id)=>id!==c.profile);
  if (!avds.length) return;
  const currentFamily=discovered.avdDetails?.[c.profile]?.family;
  const companion=droidSelect(avds,avds.find((id)=>discovered.avdDetails?.[id]?.family===(currentFamily==="Wear OS"?"Phone":"Wear OS")));
  const start=xButton("Show both in Studio",async()=>{
    if (!valid()) return;
    const name=companion.value;
    const other=[...cards.values()].find((item)=>item.engine==="Android" && item.profile===name);
    if (other) return selectDevice(other.target,true);
    start.disabled=true;
    try {
      await startDevice("start_android",{avd:name,target:nextName("android"),read_only:true},name);
    } finally {start.disabled=false;}
  });
  body.append(xField("Second emulator",companion,"Starts a disposable copy. Pairing changes in the copy end when it closes."),start);
}
function droidDownload(blob,name) {
  const link=xNode("a");
  link.href=URL.createObjectURL(blob);
  link.download=name;
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),30000);
}
function androidShare(body,c,valid) {
  const png="android-screen.png";
  const status=droidNote("");
  const capture=xButton("Save screenshot",async()=>{
    if (!valid() || c.testing) return;
    capture.disabled=true;
    try {
      const blob=await call("screenshot",{target:c.target});
      if (!valid()) return;
      droidDownload(blob,png);
      status.textContent="Screenshot saved locally.";
    } catch(e) {status.textContent=e.message;}
    finally {capture.disabled=false;}
  });
  body.append(droidNote("Save or share a single frame. The Studio control link stays private."),capture,status);
  if (!navigator.share || !navigator.canShare) return;
  const share=xButton("Share screenshot…",async()=>{
    if (!valid() || c.testing) return;
    try {
      const blob=await call("screenshot",{target:c.target});
      if (!valid()) return;
      const files=[new File([blob],png,{type:"image/png"})];
      if (!navigator.canShare({files})) throw new Error("File sharing is unavailable in this browser.");
      await navigator.share({files});
    } catch(e) {if (e.name!=="AbortError") status.textContent=e.message;}
  });
  body.append(share);
}
function androidStream(body,c,valid) {
  body.append(droidNote("Audio uses the native emulator window. Enable audio in Launch before boot. Studio records the visible preview without sound for up to two minutes."));
  const status=droidNote("");
  const record=xButton("Record preview",()=>{
    if (droid.recording) return droid.recording.stop();
    if (!valid()) return;
    const img=c.el.querySelector("img");
    if (!img.naturalWidth || !img.naturalHeight) {status.textContent="Show the device screen first.";return;}
    if (typeof MediaRecorder==="undefined") {status.textContent="Recording is unavailable in this browser.";return;}
    let stream;
    try {
      const canvas=xNode("canvas"), data=[];
      canvas.width=img.naturalWidth;
      canvas.height=img.naturalHeight;
      const ctx=canvas.getContext("2d");
      const draw=()=>{
        if (img.complete && img.naturalWidth) ctx.drawImage(img,0,0,canvas.width,canvas.height);
      };
      draw();
      stream=canvas.captureStream(4);
      const recorder=new MediaRecorder(stream);
      recorder.ondataavailable=(e)=>{if(e.data.size) data.push(e.data);};
      recorder.start(1000);
      record.textContent="Stop and save";
      status.textContent="Recording this preview. Leaving the view stops and saves the video.";
      const tick=setInterval(()=>{
        if (!valid()) return session.stop();
        draw();
        if (!c.testing && !c.paused) c.requestPreview?.();
      },300);
      const timer=setTimeout(()=>session.stop(),120000);
      const session={stop:()=>{
        clearInterval(tick);
        clearTimeout(timer);
        if (recorder.state!=="inactive") recorder.stop();
        stream.getTracks().forEach((t)=>t.stop());
        if (droid.recording===session) droid.recording=null;
      }};
      droid.recording=session;
      recorder.onstop=()=>{
        session.stop();
        record.textContent="Record preview";
        status.textContent=data.length?"Recording saved locally.":"No frames were recorded.";
        if (data.length) droidDownload(new Blob(data,{type:recorder.mimeType}),"android-preview."+(recorder.mimeType.includes("mp4")?"mp4":"webm"));
      };
    } catch(e) {stream?.getTracks().forEach((t)=>t.stop());status.textContent=e.message;}
  });
  body.append(record,status);
}
