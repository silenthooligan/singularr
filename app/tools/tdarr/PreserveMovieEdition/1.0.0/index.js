const fs = require('node:fs/promises');
const path = require('node:path');

const details = () => ({
  id: 'PreserveMovieEdition',
  name: 'Preserve Movie Edition',
  description: 'Keep the library movie edition in the final working filename before placement.',
  author: 'Singularr',
  version: '1.0.0',
  requiresVersion: '2.11.01',
  tags: 'file',
  inputs: [],
  outputs: [{ number: 1, tooltip: 'The final movie filename is ready for placement.' }],
});

function edition(stem) {
  const labels = [...stem.matchAll(/\{edition-([^{}]+)\}/gi)].map(match => match[1].trim());
  if (new Set(labels.map(label => label.toLowerCase())).size > 1 ||
      labels.some(label => !label || /[\\/:*?"<>|\x00-\x1f[\]]/.test(label))) {
    throw Error('Conflicting or invalid movie edition markers. Check this file before placing it.');
  }
  return labels[0];
}

function normalized(text) {
  return (text.toLowerCase().match(/[\p{L}\p{N}]+/gu) || []).join(' ');
}

function releaseCut(text) {
  const unrated = /\bunrated\b/.test(text), extended = /\bextended\b/.test(text);
  if (unrated && extended) return 'Unrated Extended';
  if (unrated || extended) return unrated ? 'Unrated' : 'Extended';
  const anniversary = text.match(/\b(\d{1,3})(?:st|nd|rd|th)?\s*(?:years?\s*)?anniv(?:ersary)?\b/);
  if (anniversary) {
    const n = Number(anniversary[1]);
    const ordinal = n % 100 >= 11 && n % 100 <= 13 ? 'th' : (['th', 'st', 'nd', 'rd'][n % 10] || 'th');
    return n + ordinal + ' Anniversary';
  }
  return undefined;
}

function observedCut(file, libraryStem) {
  // A container's title is free text. An exact movie title and year anchors its release suffix.
  const match = libraryStem.match(/^(.+?)\s*\(((?:19|20)\d{2})\)/) ||
    libraryStem.match(/^(.+?)[._ -]+((?:19|20)\d{2})(?:[._ -]|$)/);
  if (!match) return undefined;
  const prefix = normalized(match[1]) + ' ' + match[2] + ' ';
  const tags = file.ffProbeData?.format?.tags || {};
  const title = tags.title || tags.TITLE;
  if (typeof title !== 'string') return undefined;
  const words = normalized(title);
  return words.startsWith(prefix) ? releaseCut(words.slice(prefix.length)) : undefined;
}

function selectedLabel(labels) {
  const byKey = new Map(labels.filter(Boolean).map(label => [label.toLowerCase(), label]));
  if (byKey.has('unrated extended')) {
    for (const cut of ['unrated', 'extended', 'extended cut']) byKey.delete(cut);
  }
  if ([...byKey.keys()].some(key => /^\d+(?:st|nd|rd|th) anniversary$/.test(key))) byKey.delete('anniversary');
  if (byKey.size > 1) throw Error('The encoded movie and library file name different editions. Placement stopped.');
  return byKey.values().next().value;
}

function marked(stem, label) {
  const stripped = stem.replace(/\s*\{edition-[^{}]+\}/gi, '').trim();
  const quality = stripped.indexOf('[');
  const prefix = quality < 0 ? stripped : stripped.slice(0, quality).trimEnd();
  const suffix = quality < 0 ? '' : stripped.slice(quality);
  return [prefix, '{edition-' + label + '}', suffix].filter(Boolean).join(' ');
}

async function statIfPresent(file) {
  try { return await fs.lstat(file, { bigint: true }); }
  catch (error) { if (error.code !== 'ENOENT') throw error; return undefined; }
}

async function plugin(args) {
  const working = args.inputFileObj;
  const original = args.originalLibraryFile;
  const result = outputFileObj => ({ outputFileObj, outputNumber: 1, variables: args.variables });
  const src = path.parse(original._id);
  const out = path.parse(working._id);
  const label = selectedLabel([edition(src.name), edition(out.name),
    observedCut(original, src.name), observedCut(working, src.name)]);
  if (!label) return result(working);
  const generic = /^(?:tdarr[-_]|tdarrcachefile|output(?:$|[-_]\d)|temp(?:$|[-_]\d))/i.test(out.name);
  const stem = marked(generic ? src.name : out.name, label);
  const filename = stem + out.ext;
  const destination = path.resolve(src.dir, filename);
  if (destination !== path.resolve(original._id) && await statIfPresent(destination)) {
    throw Error('A library file already has the proposed edition filename.');
  }
  if (filename === out.base) return result(working);
  if (!args.workDir || !path.isAbsolute(working._id) || !path.isAbsolute(args.workDir)) {
    throw Error('A completed file in the Tdarr job cache is required before placement.');
  }
  const cache = await fs.realpath(args.workDir);
  const relative = path.relative(cache, await fs.realpath(out.dir));
  const file = await fs.lstat(working._id, { bigint: true });
  if (relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative) ||
      !file.isFile() || await fs.realpath(out.dir) === await fs.realpath(src.dir)) {
    throw Error('The edition filename can only be prepared inside the job cache.');
  }
  const named = path.join(out.dir, filename);
  try { await fs.link(working._id, named); }
  catch (error) {
    if (error.code !== 'EEXIST') throw error;
    const entry = await fs.lstat(named, { bigint: true });
    if (!entry.isFile() || !file.ino || file.ino !== entry.ino || file.dev !== entry.dev) {
      throw Error('A different working file already has the proposed edition filename.');
    }
  }
  return result({ ...working, _id: named, file: named });
}
module.exports = { details, plugin };
