/** Run the normal dev CLI while retaining only exit diagnostics for #614. */
import { existsSync, statfsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { Readable } from 'node:stream'

const started = performance.now()
let replayDisconnects = 0
let panics = 0
let appStarts = 0

// Before cargo creates a fresh target, the closest existing parent is on the same volume.
let buildDir = resolve(process.env.CARGO_TARGET_DIR || 'src-tauri/target')
while (!existsSync(buildDir) && dirname(buildDir) !== buildDir) buildDir = dirname(buildDir)

function report(event: string, extra: Record<string, unknown> = {}) {
  const disk = statfsSync(buildDir)
  console.log(JSON.stringify({
    at: new Date().toISOString(),
    elapsedMs: Math.round(performance.now() - started),
    event, appStarts, replayDisconnects, panics, buildVolumeFreeBytes: disk.bsize * disk.bavail, ...extra,
  }))
}

const dev = Bun.spawn([process.execPath, 'run', 'tauri', 'dev', ...process.argv.slice(2)], {
  stdin: 'inherit', stdout: 'pipe', stderr: 'pipe',
})
report('started', { launcherPid: dev.pid })
const heartbeat = setInterval(() => report('alive'), 60_000)
async function observe(stream: ReadableStream<Uint8Array>) {
  const lines = createInterface({ input: Readable.fromWeb(stream), crlfDelay: Infinity })
  for await (const line of lines) {
    if (/startup_phase.*setup_complete/.test(line)) {
      appStarts++
      report('app_ready')
    }
    if (/replay_trace/.test(line) && /connection_closed/.test(line)) {
      replayDisconnects++
      report('replay_connection_closed')
    }
    if (/panicked at/.test(line)) {
      panics++
      report('panic')
    }
    const childExit = /exited with code (\d+)/i.exec(line)
    if (childExit) report('reported_exit', { code: Number(childExit[1]) })
  }
}
try {
  const [exitCode] = await Promise.all([dev.exited, observe(dev.stdout), observe(dev.stderr)])
  report('exited', { exitCode, signal: dev.signalCode })
  process.exitCode = exitCode
} finally {
  clearInterval(heartbeat)
}
