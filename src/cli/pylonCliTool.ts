/** Lightweight tool and error envelope shared by the bridge and command service. */
import type { PylonCliInput, PylonCliToolOutput } from './pylonCliPorts.ts'

/** 错误文本归一（#36）：Tauri 命令 reject 的是 PylonError 序列化出的结构化
 *  对象 `{code, message}`，不是 Error 实例——裸 String(obj) 得到 "[object Object]"，
 *  真实失败原因（kind 门禁、revision 冲突等）全部丢失。优先取结构化 message，
 *  其余对象受控 JSON 序列化兜底。pylonCliBridge 的 native 回包同用此实现。 */
export function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message
  if (typeof error === 'object' && error !== null) {
    const message = (error as { message?: unknown }).message
    if (typeof message === 'string' && message !== '') return message
    try {
      return JSON.stringify(error)
    } catch {
      return String(error)
    }
  }
  return String(error)
}

export function createPylonCliTool(service: {
  execute(input: PylonCliInput, options: { signal?: AbortSignal }): Promise<unknown>
}) {
  return {
    name: 'pylon_cli' as const,
    async execute(input: PylonCliInput, options: { signal?: AbortSignal } = {}): Promise<PylonCliToolOutput> {
      try {
        return { ok: true, result: await service.execute(input, options) }
      } catch (error) {
        return { ok: false, error: { code: 'pylon_cli_error', message: errorMessage(error) } }
      }
    },
  }
}
