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
  const sourceLabel = edition(src.name);
  const outputLabel = edition(out.name);
  if (!sourceLabel && !outputLabel) return result(working);
  if (sourceLabel && outputLabel && sourceLabel.toLowerCase() !== outputLabel.toLowerCase()) {
    throw Error('The encoded movie and library file name different editions. Placement stopped.');
  }
  const generic = /^(?:tdarr[-_]|tdarrcachefile|output(?:$|[-_]\d)|temp(?:$|[-_]\d))/i.test(out.name);
  const stem = marked(generic ? src.name : out.name, sourceLabel || outputLabel);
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
