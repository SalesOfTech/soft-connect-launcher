import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { basename, dirname, isAbsolute } from 'node:path';

const output = process.argv[2];
if (process.argv.length !== 3 || !isAbsolute(output) || basename(output) !== 'installer.nsi') {
  throw new Error('Usage: node template.mjs <absolute path to installer.nsi>');
}

// Tauri CLI 2.13.1 (tauri-bundler 2.11.1). Keep Tauri's includes, sections,
// updater and maintenance flow unchanged. Review this pin with every CLI bump.
const revision = 'e8a798648533627cda58889c09ec970a47e56dc8';
const digest = 'e313b8af98f5359f0008aeff78138e3b29e905537d79a30f4c709eaccecf4c10';
const url = `https://raw.githubusercontent.com/tauri-apps/tauri/${revision}/crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi`;
const response = await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(30_000) });
if (!response.ok) throw new Error(`Tauri NSIS template download failed (HTTP ${response.status})`);
const bytes = Buffer.from(await response.arrayBuffer());
if (createHash('sha256').update(bytes).digest('hex') !== digest) {
  throw new Error('Unexpected Tauri NSIS template checksum');
}

let template = bytes.toString('utf8');
function replaceOnce(anchor, replacement) {
  const offset = template.indexOf(anchor);
  if (offset < 0 || offset !== template.lastIndexOf(anchor)) {
    throw new Error(`Expected exactly one occurrence of ${anchor}`);
  }
  template = template.replace(anchor, () => replacement);
}

replaceOnce(
  '!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive\n!insertmacro MUI_PAGE_WELCOME',
  '!define MUI_PAGE_CUSTOMFUNCTION_PRE ConnectWelcome\n!insertmacro MUI_PAGE_WELCOME',
);
replaceOnce(
  '!insertmacro MUI_PAGE_DIRECTORY',
  '!define MUI_PAGE_CUSTOMFUNCTION_SHOW ConnectDirectory\n!insertmacro MUI_PAGE_DIRECTORY',
);
replaceOnce(
  '!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipIfPassive\n!insertmacro MUI_UNPAGE_CONFIRM',
  '!define MUI_PAGE_CUSTOMFUNCTION_PRE un.ConnectConfirm\n!insertmacro MUI_UNPAGE_CONFIRM',
);
for (const [prefix, page] of [['', 'MUI_PAGE_INSTFILES'], ['un.', 'MUI_UNPAGE_INSTFILES']]) {
  replaceOnce(`!insertmacro ${page}`, [
    `!define MUI_PAGE_CUSTOMFUNCTION_SHOW ${prefix}ConnectTrack`,
    `!define MUI_PAGE_CUSTOMFUNCTION_LEAVE ${prefix}ConnectFinish`,
    `!insertmacro ${page}`,
    `!insertmacro ConnectCallbacks "${prefix}"`,
  ].join('\n'));
}

await mkdir(dirname(output), { recursive: true });
await writeFile(output, template, 'utf8');
