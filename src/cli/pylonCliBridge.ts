import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { IS_TAURI } from '../infrastructure/tauri/env.ts'
import { logError } from '../contracts/frontendLogSink.ts'
import { createPylonCliTool, errorMessage } from './pylonCliTool.ts'
import type { PylonCliInput } from './pylonCliPorts.ts'

interface CliFrontendRequest {
  requestId: string
  command: string
  args: Record<string, unknown>
  timeoutMs: number
}

interface CliFrontendCancel {
  requestId: string
}

let installation: Promise<() => void> | undefined

export function installPylonCliBridge(): Promise<() => void> {
  if (!IS_TAURI) return Promise.resolve(() => undefined)
  installation ??= install()
  return installation
}

// Register the listeners and tool immediately. The command implementations
// and their service ports are needed only when an actual command arrives.
async function executePylonCli(input: PylonCliInput, options: { signal?: AbortSignal } = {}): Promise<unknown> {
  const { getPylonCliService } = await import('./pylonCliRuntime.ts')
  options.signal?.throwIfAborted()
  return getPylonCliService().execute(input, options)
}

async function install(): Promise<() => void> {
  const controllers = new Map<string, AbortController>()
  const unlistenRequest = await listen<CliFrontendRequest>('pylon:cli-request', event => {
    const request = event.payload
    const controller = new AbortController()
    controllers.set(request.requestId, controller)
    void executePylonCli({
      command: request.command,
      args: request.args,
      timeoutMs: request.timeoutMs,
    }, { signal: controller.signal }).then(
      result => invoke('pylon_cli_respond', { requestId: request.requestId, result }),
      error => invoke('pylon_cli_respond', {
        requestId: request.requestId,
        error: errorMessage(error),
      }),
    ).catch(error => logError('Pylon CLI 回包失败', error))
      .finally(() => controllers.delete(request.requestId))
  })
  const unlistenCancel = await listen<CliFrontendCancel>('pylon:cli-cancel', event => {
    controllers.get(event.payload.requestId)?.abort(new DOMException('CLI request cancelled', 'AbortError'))
  })
  window.__PYLON_CLI_TOOL__ = createPylonCliTool({ execute: executePylonCli })
  await invoke('pylon_cli_ready')
  return () => {
    unlistenRequest()
    unlistenCancel()
    for (const controller of controllers.values()) controller.abort()
    controllers.clear()
    delete window.__PYLON_CLI_TOOL__
    installation = undefined
  }
}

declare global {
  interface Window {
    /** Single structured Agent Tool required by D-009. */
    __PYLON_CLI_TOOL__?: ReturnType<typeof createPylonCliTool>
  }
}
