const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { plugin } = require(process.env.TDARR_EDITION_PLUGIN || './tdarr/PreserveMovieEdition/1.0.0');

test('Tdarr preserves the movie edition across conversions and retries', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'movie-edition-'));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const library = path.join(root, 'library'), cache = path.join(root, 'cache');
  await fs.mkdir(library); await fs.mkdir(cache);
  const file = 'A Movie (2010) {edition-Unrated Extended} [1080p]';
  const original = path.join(library, file + '.mkv');
  const work = path.join(cache, 'tdarr-output.mp4');
  await fs.writeFile(original, 'original'); await fs.writeFile(work, 'encoded');
  const args = { originalLibraryFile: { _id: original }, inputFileObj: { _id: work }, workDir: cache, variables: {} };
  const expected = path.join(cache, file + '.mp4');
  for (let i = 0; i < 2; i++) assert.equal((await plugin(args)).outputFileObj._id, expected);
  assert.equal(await fs.readFile(expected, 'utf8'), 'encoded');
  assert.equal(await fs.readFile(original, 'utf8'), 'original');
  await fs.unlink(expected); await fs.writeFile(expected, 'sibling');
  await assert.rejects(plugin(args), /different working file/);
  await fs.writeFile(path.join(library, file + '.mp4'), 'different edition');
  await assert.rejects(plugin(args), /library file already/);
});

test('unmarked files pass through and conflicting cuts stop placement', async () => {
  const args = { originalLibraryFile: { _id: '/lib/Movie.mkv' }, inputFileObj: { _id: '/cache/output.mkv' } };
  assert.equal((await plugin(args)).outputFileObj, args.inputFileObj);
  args.originalLibraryFile._id = '/lib/Movie {edition-Theatrical}.mkv';
  args.inputFileObj._id = '/cache/Movie {edition-Extended}.mp4';
  await assert.rejects(plugin(args), /different editions/);
});

test('Tdarr recovers a verified embedded edition when the source basename lost it', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'edition-probe-'));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const cache = path.join(root, 'cache');
  await fs.mkdir(cache);
  for (const [release, label] of [['40th.Anniv', '40th Anniversary'], ['Unrated Extended', 'Unrated Extended']]) {
    const original = path.join(root, 'A Movie (2010) [1080p].mkv');
    const input = path.join(cache, 'tdarr-output.mp4');
    await fs.writeFile(original, 'source');
    await fs.writeFile(input, 'encoded');
    const args = { originalLibraryFile: { _id: original, ffProbeData: { format: { tags: { title: 'A.Movie.2010.' + release } } } },
      inputFileObj: { _id: input }, workDir: cache, variables: {} };
    const result = await plugin(args);
    assert.equal(path.basename(result.outputFileObj._id), 'A Movie (2010) {edition-' + label + '} [1080p].mp4');
    args.originalLibraryFile.ffProbeData.format.tags.title = 'A Movie 2 (2010) ' + release;
    assert.equal((await plugin(args)).outputFileObj, args.inputFileObj);
  }
});
