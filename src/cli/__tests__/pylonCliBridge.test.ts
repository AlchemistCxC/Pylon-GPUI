import { expect, it, vi } from 'vitest'
import { installPylonCliBridge } from '../pylonCliBridge.ts'

const transport = vi.hoisted(() => ({
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  invoke: vi.fn(async (..._args: unknown[]) => undefined),
  execute: vi.fn(async () => 'done'),
  loaded: vi.fn(),
}))

vi.mock('../../infrastructure/tauri/env.ts', () => ({ IS_TAURI: true }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: transport.invoke }))
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, listener: (event: { payload: unknown }) => void) => {
    transport.listeners.set(name, listener)
    return () => transport.listeners.delete(name)
  },
}))
vi.mock('../pylonCliRuntime.ts', () => {
  transport.loaded()
  return { getPylonCliService: () => ({ execute: transport.execute }) }
})

it('announces readiness before loading commands and honors a cancellation during the first import', async () => {
  vi.stubGlobal('window', {})
  const dispose = await installPylonCliBridge()
  try {
    expect(transport.invoke).toHaveBeenCalledWith('pylon_cli_ready')
    expect(transport.loaded).not.toHaveBeenCalled()
    const requestId = 'first'
    transport.listeners.get('pylon:cli-request')!({ payload: { requestId, command: 'plugin list', args: {}, timeoutMs: 5000 } })
    transport.listeners.get('pylon:cli-cancel')!({ payload: { requestId } })
    await vi.waitFor(() => expect(transport.invoke).toHaveBeenCalledWith('pylon_cli_respond', {
      requestId, error: 'CLI request cancelled',
    }))
    expect(transport.execute).not.toHaveBeenCalled()
    await expect(window.__PYLON_CLI_TOOL__!.execute({ command: 'plugin list' })).resolves.toEqual({ ok: true, result: 'done' })
    expect(transport.loaded).toHaveBeenCalledOnce()
    expect(transport.execute).toHaveBeenCalledOnce()
  } finally {
    dispose()
    vi.unstubAllGlobals()
  }
})
