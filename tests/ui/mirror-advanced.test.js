// Advanced in the Mirror sheet: how its choices are saved.
const test = require("node:test");
const assert = require("node:assert/strict");
const { createSaver } = require("../../ui/mirror-advanced.js");

/** A set_mirror_options stand-in whose replies the test releases one by one. */
function slowSend() {
  const sent = [];
  const replies = [];
  const send = (options) => new Promise((resolve, reject) => { sent.push(options); replies.push({ resolve, reject }); });
  return { sent, replies, send };
}
const tick = () => new Promise((r) => setImmediate(r));

test("choices made while a save is on its way are all kept, and only the newest options are sent", async () => {
  const s = slowSend();
  const results = [];
  const save = createSaver(s.send, (err) => results.push(err));
  const options = {};
  options.fps = 60; save(options);
  options.bitrate_kbps = 8000; save(options);  // before the first reply
  options.audio = false; save(options);
  assert.deepEqual(s.sent, [{ fps: 60 }], "one save at a time");
  s.replies[0].resolve({ mirror: { fps: 60 } }); // the older reply must not undo Quality
  await tick();
  assert.deepEqual(s.sent[1], { fps: 60, bitrate_kbps: 8000, audio: false });
  s.replies[1].resolve({});
  await tick();
  assert.equal(s.sent.length, 2);
  assert.deepEqual(results, [null]);
});

test("a save that fails is reported, and the next one can succeed", async () => {
  const s = slowSend();
  const results = [];
  const save = createSaver(s.send, (err) => results.push(err));
  save({ fps: 30 });
  s.replies[0].reject("disk full");
  await tick();
  assert.deepEqual(results, ["disk full"]);
  save({ fps: 60 });
  s.replies[1].resolve({});
  await tick();
  assert.deepEqual(results, ["disk full", null]);
});

/** A container stand-in: Advanced only sets innerHTML and listens for clicks and changes. */
function fakeContainer() {
  return { innerHTML: "", addEventListener() {} };
}

test("an Extend resolution choice applies to the selected TV for that connection", async () => {
  const { create } = require("../../ui/mirror-advanced.js");
  const calls = [];
  const listeners = {};
  const container = { innerHTML: "", addEventListener: (name, listener) => { listeners[name] = listener; } };
  const advanced = create(container, async (cmd) => {
    calls.push(cmd);
    return { mirror: { virtual_resolution: "1920x1080" } };
  });
  const sizes = [[1280, 720], [1920, 1080], [2560, 1440]];
  await tick();
  advanced.setExtension(sizes, "conference", [1280, 720]);
  assert.deepEqual(advanced.resolution(), [1280, 720]);
  listeners.change({ target: { dataset: { field: "virtual_resolution" }, value: "2560x1440" } });
  advanced.setExtension(sizes, "conference", [1280, 720]);
  assert.deepEqual(advanced.resolution(), [2560, 1440]);
  advanced.setExtension(sizes, "lobby");
  assert.deepEqual(advanced.resolution(), [1920, 1080]);
  assert.deepEqual(calls, ["get_prefs"]);
});

test("mounting Advanced doesn't start the mirror sender; opening the Mirror sheet asks it once", async () => {
  const { create } = require("../../ui/mirror-advanced.js");
  const calls = [];
  const invoke = async (cmd) => {
    calls.push(cmd);
    if (cmd === "get_prefs") return { mirror: {} };
    if (cmd === "mirror_capabilities") return { audio: true };
    throw new Error(`unexpected ${cmd}`);
  };
  const advanced = create(fakeContainer(), invoke);
  await tick();
  assert.ok(!calls.includes("mirror_capabilities"), "a boot launch must not spawn the sender");
  assert.equal(advanced.sendsSound(), false, "Sound is unknown until the sender has been asked");

  advanced.loadCapabilities();
  advanced.loadCapabilities(); // the sheet opened again
  await tick();
  assert.equal(calls.filter((c) => c === "mirror_capabilities").length, 1);
  assert.equal(advanced.sendsSound(), true);
});

test("a failed capabilities ask is tried again the next time the sheet opens", async () => {
  const { create } = require("../../ui/mirror-advanced.js");
  let asks = 0;
  const invoke = async (cmd) => {
    if (cmd === "get_prefs") return {};
    if (cmd === "mirror_capabilities") { asks += 1; if (asks === 1) throw "not ready"; return { audio: true }; }
    throw new Error(`unexpected ${cmd}`);
  };
  const advanced = create(fakeContainer(), invoke);
  advanced.loadCapabilities();
  await tick();
  assert.equal(advanced.sendsSound(), false);
  advanced.loadCapabilities();
  await tick();
  assert.equal(asks, 2);
  assert.equal(advanced.sendsSound(), true);
});

test("a choice made before the saved options load is ignored, so the saved ones are never dropped", async () => {
  const { create } = require("../../ui/mirror-advanced.js");
  let loadPrefs;
  const saved = [];
  const invoke = (cmd, args) => {
    if (cmd === "get_prefs") return new Promise((resolve) => { loadPrefs = resolve; });
    if (cmd === "set_mirror_options") { saved.push(args.options); return Promise.resolve({}); }
    return Promise.reject(new Error(`unexpected ${cmd}`));
  };
  const listeners = {};
  const container = { innerHTML: "", addEventListener(type, fn) { listeners[type] = fn; } };
  create(container, invoke);
  listeners.click({ target: { closest: (sel) => (sel === ".oai-disclose" ? {} : null) } }); // open Advanced
  assert.match(container.innerHTML, /<select id="adv-fps" data-field="fps" disabled>/, "rows wait for the saved options");
  listeners.change({ target: { dataset: { field: "fps" }, value: "30" } }); // too early
  await tick();
  assert.deepEqual(saved, [], "nothing is saved before the options load");

  loadPrefs({ mirror: { bitrate_kbps: 8000, audio: false } });
  await tick();
  assert.doesNotMatch(container.innerHTML, /data-field="fps" disabled/);
  listeners.change({ target: { dataset: { field: "fps" }, value: "30" } });
  await tick();
  assert.deepEqual(saved, [{ bitrate_kbps: 8000, audio: false, fps: 30 }]);
});
