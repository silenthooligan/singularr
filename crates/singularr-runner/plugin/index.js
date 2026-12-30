'use strict';
// One step of a Singularr run, on a Tdarr node. Written by Singularr: install it as it is.
//
// The rules (what a step does to a file, and with which arguments) are WebAssembly built from
// Singularr's own source, below as text. They read and write nothing. This file asks them for the
// next thing to do, does it, and tells them what came of it. It starts three programs only (ffmpeg,
// ffprobe and mkvmerge), each with a list of arguments and no shell, and it writes only in the
// folder of the run: `work`, `steps` and `result.json`.
//
// What a node may set in its environment: SINGULARR_FFMPEG, SINGULARR_FFPROBE and
// SINGULARR_MKVMERGE (the programs, where Tdarr's own are not wanted), and SINGULARR_ENCODER
// (nvenc or software, else found by trying).
const { spawn } = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');

const VERSION = '@VERSION@';
const RULES = '@RULES@';

const details = () => ({
  id: 'SingularrStep',
  name: 'Singularr Step',
  description: 'One step of a run that Singularr planned. Singularr writes the flows that use it.',
  author: 'Singularr',
  version: VERSION,
  requiresVersion: '2.11.01',
  tags: 'video,audio,subtitle',
  style: { borderColor: '#6efefc' },
  inputs: [{
    label: 'Step',
    name: 'step',
    type: 'string',
    defaultValue: '0',
    inputUI: { type: 'text' },
    tooltip: 'The number of the step in the run, from 0. Singularr sets it.',
  }],
  outputs: [{ number: 1, tooltip: 'The step is done.' }],
});

let loaded;
function rules() {
  if (!loaded) {
    loaded = new WebAssembly.Instance(new WebAssembly.Module(Buffer.from(RULES, 'base64')), {}).exports;
  }
  return loaded;
}

/** The next thing to do for a step, or its end. */
function advance(ask) {
  const r = rules();
  const text = Buffer.from(JSON.stringify(ask));
  const at = r.take(text.length) >>> 0;
  new Uint8Array(r.memory.buffer, at, text.length).set(text);
  // The answer: its length in four bytes, then the text. `next` lets go of what it was given.
  const out = r.next(at, text.length) >>> 0;
  const size = new DataView(r.memory.buffer).getUint32(out, true);
  const reply = JSON.parse(Buffer.from(r.memory.buffer, out + 4, size).toString('utf8'));
  r.release(out, size + 4);
  return reply;
}

const now = () => new Date().toISOString().replace(/\.\d+Z$/, 'Z');
const bare = (name) => typeof name === 'string' && name !== '' && name !== '.' && name !== '..'
  && !/[/\\\0]/.test(name);
/** A temporary file of a step, by its name. */
const temporary = (name) => /^\..*\.(part|join\.json)$/.test(name);

function below(dir, relative) {
  const parts = String(relative).split('/');
  if (!parts.every(bare)) throw new Error(`Not a path of the run: ${relative}`);
  return path.join(dir, ...parts);
}

function inWork(work, name) {
  if (!bare(name)) throw new Error(`Not a file name: ${name}`);
  return path.join(work, name);
}

/** A folder of the run, which Singularr's own account can empty later. A link is no such folder. */
async function folder(at) {
  try {
    await fs.mkdir(at);
    await fs.chmod(at, 0o2775).catch(() => {});
  } catch (err) {
    if (err.code !== 'EEXIST') throw err;
  }
  if (!(await fs.lstat(at)).isDirectory()) throw new Error(`${at} is not a folder`);
  return at;
}

async function readJson(at) {
  try {
    return JSON.parse(await fs.readFile(at, 'utf8'));
  } catch (err) {
    if (err.code === 'ENOENT' || err instanceof SyntaxError) return null;
    throw err;
  }
}

/** Written beside its place, then named: a reader never sees half a file. */
async function writeJson(at, value) {
  const part = `${at}.${process.pid}.tmp`;
  await fs.writeFile(part, `${JSON.stringify(value, null, 1)}\n`);
  await fs.chmod(part, 0o664).catch(() => {});
  await fs.rename(part, at);
}

async function sweep(work) {
  const left = (await fs.readdir(work)).filter(temporary);
  for (const name of left) await fs.rm(path.join(work, name), { force: true });
  return left.length;
}

/** The program of this name: the environment's, Tdarr's own ffmpeg, or the one beside it. */
async function program(name, args) {
  const set = process.env[`SINGULARR_${name.toUpperCase()}`];
  if (set) return set;
  if (name === 'mkvmerge') return name;
  const ffmpeg = args.ffmpegPath || 'ffmpeg';
  if (name === 'ffmpeg') return ffmpeg;
  const base = path.basename(ffmpeg);
  if (!base.includes('ffmpeg')) return name;
  const probe = base.replace('ffmpeg', 'ffprobe');
  if (path.basename(ffmpeg) === ffmpeg) return probe;
  const beside = path.join(path.dirname(ffmpeg), probe);
  return fs.access(beside).then(() => beside, () => name);
}

/** How far a program is, in per cent, from what it writes: ffmpeg's time or mkvmerge's share. */
function share(name, text, span) {
  if (name === 'mkvmerge') {
    const all = text.match(/(\d{1,3})%/g);
    return all ? parseInt(all[all.length - 1], 10) : null;
  }
  const all = text.match(/out_time_us=(\d+)/g);
  if (!all || !span) return null;
  return Number(all[all.length - 1].split('=')[1]) / 10 / span;
}

const MOST = 64 * 1024 * 1024;
const LAST = 32 * 1024;

/** Start a program, wait for its end, and keep of its output what was asked for. */
function start(command, list, act, work, args) {
  return new Promise((resolve) => {
    const began = Date.now();
    const got = { code: null, late: false, error: null, text: '', bytes: null, said: '', took: 0 };
    const child = spawn(command, list, {
      cwd: work, shell: false, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    });
    const stop = () => child.kill('SIGKILL');
    process.on('exit', stop);
    const timer = act.limit ? setTimeout(() => { got.late = true; stop(); }, act.limit * 1000) : null;
    let bytes = 0;
    let told = 0;
    const kept = [];
    let tail = '';
    child.stdout.on('data', (chunk) => {
      bytes += chunk.length;
      if (act.keep === 'all' && bytes <= MOST) kept.push(chunk);
      if (act.keep === 'all' || (act.keep === 'count' && !act.span_ms)) return;
      const text = chunk.toString('utf8');
      if (act.keep === 'tail') tail = (tail + text).slice(-LAST);
      const at = share(act.tool, text, act.span_ms);
      if (at !== null && Date.now() - told > 2000) {
        told = Date.now();
        args.updateWorker({ percentage: Math.max(0, Math.min(99.9, Math.round(at * 10) / 10)) });
      }
    });
    let said = '';
    let line = '';
    child.stderr.on('data', (chunk) => {
      const lines = (line + chunk.toString('utf8')).split('\n');
      line = lines.pop();
      // What ffmpeg's null output says of times is not the file's fault.
      const own = lines.filter((l) => !l.startsWith('[null @') && !l.includes('Last message repeated'));
      if (own.length) said = `${said}${own.join('\n')}\n`.slice(-LAST);
    });
    let done = false;
    const end = (code, error) => {
      if (done) return;
      done = true;
      if (timer) clearTimeout(timer);
      process.removeListener('exit', stop);
      got.code = code;
      got.error = error;
      got.bytes = bytes;
      got.text = act.keep === 'all' ? Buffer.concat(kept).toString('utf8') : tail;
      got.said = said + line;
      got.took = Math.round((Date.now() - began) / 10) / 100;
      resolve(got);
    };
    child.on('error', (err) => end(null, err.code === 'ENOENT'
      ? `${command} is not on this node` : err.message));
    child.on('close', (code) => end(code, null));
  });
}

async function run(act, at, args) {
  const command = await program(act.tool, args);
  let list = act.args;
  let options = null;
  if (act.by_file) {
    // mkvmerge takes an argument that starts with @ for a file of arguments. In its JSON file no
    // argument means that, whatever a title or a file is called.
    options = path.join(at.work, `.${at.index}.join.json`);
    await fs.writeFile(options, JSON.stringify(act.args));
    list = [`@${options}`];
  }
  args.updateWorker({ CLIType: act.tool, preset: act.args.join(' ').slice(0, 2000) });
  try {
    return await start(command, list, act, at.work, args);
  } finally {
    if (options) await fs.rm(options, { force: true });
  }
}

async function sizeOf(at) {
  try {
    const seen = await fs.stat(at);
    return seen.isFile() ? seen.size : null;
  } catch (err) {
    return null;
  }
}

/** Do one thing the rules ask for. */
async function perform(act, at, args) {
  switch (act.do) {
    case 'forget':
      await fs.rm(path.join(at.dir, 'result.json'), { force: true });
      return {};
    case 'sweep':
      return { count: await sweep(at.work) };
    case 'run':
      return run(act, at, args);
    case 'size':
      return { bytes: await sizeOf(below(at.dir, act.path)) };
    case 'text': {
      const file = inWork(at.work, act.name);
      const size = await sizeOf(file);
      return { text: size !== null && size <= MOST ? await fs.readFile(file, 'utf8') : '' };
    }
    case 'take': {
      const to = inWork(at.work, act.name);
      try {
        await fs.rename(inWork(at.work, act.from), to);
      } catch (err) {
        return { bytes: null, error: err.message };
      }
      await fs.chmod(to, 0o664).catch(() => {});
      return { bytes: await sizeOf(to) };
    }
    case 'drop':
      await fs.rm(inWork(at.work, act.name), { force: true });
      return {};
    default:
      throw new Error(`The step runner does not know how to ${act.do}.`);
  }
}

async function plugin(args) {
  const step = String(args.inputs.step).trim();
  if (!/^\d{1,3}$/.test(step)) throw new Error(`Step ${step} is no number.`);
  const index = Number(step);
  const queued = args.originalLibraryFile._id;
  const dir = path.dirname(queued);
  const doc = await readJson(path.join(dir, 'run.json'));
  if (!doc || !Array.isArray(doc.steps)) {
    throw new Error(`No run of Singularr beside ${queued}: this flow takes only the files Singularr sends.`);
  }
  const at = { dir, index, work: await folder(path.join(dir, 'work')) };
  const steps = await folder(path.join(dir, 'steps'));
  const place = (n) => below(steps, `${n}-${doc.steps[n].kind}.json`);
  const evidence = {};
  for (let n = 0; n < doc.steps.length; n += 1) {
    const held = await readJson(place(n));
    if (held) evidence[n] = held;
  }
  const ask = {
    index,
    dir,
    file: path.basename(queued),
    run: doc,
    evidence,
    result: await readJson(path.join(dir, 'result.json')),
    node: {
      name: process.env.nodeName || os.hostname(),
      encoder: process.env.SINGULARR_ENCODER || null,
      preset: process.env.SINGULARR_SOFTWARE_PRESET || null,
    },
    seen: [],
  };
  const started = now();
  for (;;) {
    const reply = advance(ask);
    if (reply.refused !== undefined) throw new Error(reply.refused);
    if (reply.done) {
      const { done } = reply;
      done.log.forEach((line) => args.jobLog(line));
      if (!done.ok) await sweep(at.work);
      // The result first: when a run ends without need and stops between the two, the next pass
      // still knows it.
      if (done.result) await writeJson(path.join(dir, 'result.json'), { ...done.result, ended: now() });
      if (done.evidence) await writeJson(place(index), { ...done.evidence, started, ended: now() });
      if (!done.ok) throw new Error(done.log[done.log.length - 1]);
      return { outputFileObj: args.inputFileObj, outputNumber: 1, variables: args.variables };
    }
    const act = reply.do;
    ask.seen.push({ act, got: await perform(act, at, args) });
  }
}

module.exports = { details, plugin };
