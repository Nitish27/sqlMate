// `npm audit` has no list of accepted advisories, so this adds one.
import { spawnSync } from 'node:child_process';

const accepted = {
  // Monaco ships its own copy and uses it only for Markdown in hovers, which this app never
  // provides. The content security policy also blocks inline scripts. Fixed in monaco-editor 0.58.
  dompurify: 'monaco-editor 0.55',
  'monaco-editor': 'only through dompurify',
};

const audit = spawnSync('npm', ['audit', '--json'], { encoding: 'utf8', shell: process.platform === 'win32' });
const { vulnerabilities } = JSON.parse(audit.stdout);
if (!vulnerabilities) throw new Error(`npm audit did not run: ${audit.stdout}`);

const open = Object.values(vulnerabilities).filter(({ name }) => !(name in accepted));
for (const { name, severity, range } of open) console.error(`${severity}: ${name} ${range}`);
if (open.length > 0) process.exit(1);
console.log('No new npm advisories.');
