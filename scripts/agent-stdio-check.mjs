// Starts the helper the way MCP clients do, with pipes, and checks that it answers a request on
// stdout. Used by CI on Windows, where the release app has no console.
//
//   node scripts/agent-stdio-check.mjs <path to stdio_check or sqlmate-db> [--mcp]
import { spawn } from 'node:child_process';

const [exe, ...args] = process.argv.slice(2);
if (!exe) {
  console.error('usage: node scripts/agent-stdio-check.mjs <program> [arguments]');
  process.exit(2);
}

function check(windowsHide) {
  return new Promise((resolve, reject) => {
    const child = spawn(exe, args, { stdio: ['pipe', 'pipe', 'pipe'], windowsHide, env: { ...process.env, SQLMATE_AGENTS_NO_LAUNCH: '1' } });
    let out = '';
    let err = '';
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error(`No answer within 10 s (windowsHide: ${windowsHide}). stderr: ${err}`));
    }, 10_000);
    child.stdout.on('data', (data) => { out += data; });
    child.stderr.on('data', (data) => { err += data; });
    child.on('error', (error) => { clearTimeout(timer); reject(error); });
    child.on('close', (code) => {
      clearTimeout(timer);
      const line = out.split('\n').find((text) => text.trim()) ?? '';
      let answer;
      try {
        answer = JSON.parse(line);
      } catch {
        reject(new Error(`stdout is not one JSON line (windowsHide: ${windowsHide}): ${JSON.stringify(out)}. stderr: ${err}`));
        return;
      }
      if (answer?.jsonrpc !== '2.0' || answer?.id !== 1 || answer?.error?.code !== -32000) {
        reject(new Error(`Unexpected answer (windowsHide: ${windowsHide}): ${line}`));
        return;
      }
      resolve({ code, message: answer.error.message });
    });
    child.stdin.end('{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n');
  });
}

for (const windowsHide of [true, false]) {
  const { code, message } = await check(windowsHide);
  console.log(`windowsHide ${windowsHide}: exit ${code}, answered "${message}"`);
}
