/**
 * messageProjection — canonical 事件流 → 前端 Message[] 投影（A1-c P3）。
 *
 * 与 chatEventController 的 live/replay 落卡语义对齐（同一 wire 三路径深等）：
 * - user.message → user 消息（新 user 前清 running）；
 * - assistant.text.delta / assistant.thinking.delta → 末条同 role 且
 *   （running 或外部 identity 相同）聚合，否则新建 running 消息；
 * - tool.call.started → 建 running 工具卡；tool.call.updated/completed/failed →
 *   更新 output/status 并完成；无 toolCallId 的工具事件跳过（与 replay 一致）；
 * - turn.completed / turn.failed → settle 全部 running（与 replay 终态一致，
 *   error 文本不额外落卡）；
 * - unknown → 跳过（raw 保留在事件流，不丢）。
 *
 * 用途：canonical 首屏占位 / restart recovery。仅依赖 domains + 类型，不落盘。
 */
import type { Message } from '../chat/messageTypes'
import type { EventProjector } from '../../contracts/eventProjector.ts'
import { getPluginServiceRegistry } from '../../plugin-runtime/runtimeServices.ts'
import { getToolSummary } from '../tool/toolPresentation.ts'
import { normalizeRawEvent } from './canonicalNormalizer.ts'
import { expandTurnUnitRows } from './canonicalUnit.ts'
import type { CanonicalConversationEvent } from './eventSchema.ts'
import { projectCanonicalMessages, reconcileOptimisticUserEvents } from './messageProjectionRules.ts'

export function listCanonicalMessageProjectors(): EventProjector[] {
  return getPluginServiceRegistry().list<EventProjector>('event-projector')
}

function resolveActiveCanonicalMessageProjector(): EventProjector | undefined {
  return listCanonicalMessageProjectors()[0]
}

function eventProjectionKey(event: CanonicalConversationEvent): string {
  const typed = event.typedPayload as { text?: unknown; tool?: { rawInput?: unknown } } | undefined
  return JSON.stringify([
    event.eventType,
    event.identity ?? null,
    typed?.text ?? null,
    typed?.tool?.rawInput ?? null,
  ])
}

function canonicalRecoveryMetadata(event: CanonicalConversationEvent): Record<string, unknown> | undefined {
  if (!event.rawPayload || typeof event.rawPayload !== 'object') return undefined
  const root = event.rawPayload as { update?: unknown; params?: { update?: unknown } }
  const update = root.update ?? root.params?.update
  if (!update || typeof update !== 'object') return undefined
  const meta = (update as { _meta?: unknown })._meta
  if (!meta || typeof meta !== 'object' || (meta as { pylonCanonicalRecovery?: unknown }).pylonCanonicalRecovery !== true) {
    return undefined
  }
  return meta as Record<string, unknown>
}

function canonicalRecoveryAnchor(event: CanonicalConversationEvent, meta: Record<string, unknown>): CanonicalConversationEvent | undefined {
  const anchor = (meta as { pylonReplayAnchor?: unknown }).pylonReplayAnchor
  if (!anchor || typeof anchor !== 'object') return undefined
  return normalizeRawEvent(anchor, {
    owner: event.owner,
    clientGeneration: event.clientGeneration,
    sequence: event.sequence,
    receivedAt: event.receivedAt,
  }).event
}

/**
 * Resolve the single append-only journal into one effective projection stream.
 *
 * Bug2（2026-08-20）：不再把 `history.snapshot` 纳入投影。canonical_events 的权威数据是
 * dispatcher 逐条 ingest 的实时逐 chunk 行（user/assistant.text/tool.call.*，已按真实交错序
 * 持久化，sequence 单调）。`history.snapshot` 是 agent（Hermes）分组重放导入的产物
 * （text→tools 批量），若作为"快照基线"整块前置会盖过实时交错序 → 工具/文字聚簇。
 * 因此 snapshot 不作为完整投影基线；迁移标记的缺失 replay 行从 canonical 末尾按锚点归位，
 * 更老的 snapshot-only journal 则仅补回缺失用户事件。
 */
export function effectiveCanonicalProjectionEvents(
  events: readonly CanonicalConversationEvent[],
): CanonicalConversationEvent[] {
  const sorted = [...events].sort((left, right) => left.sequence - right.sequence)
  // #81 L2：单元行在此展开为 segment 级 canonical 事件（读侧优先消费单元——
  // compact 读只返回单元 + 未覆盖行；L3 裁剪后逐行数据已不在库内）。
  const expanded = expandTurnUnitRows(sorted)
  const live = reconcileOptimisticUserEvents(expanded.filter(event => event.eventType !== 'history.snapshot'))
  const recovered: { event: CanonicalConversationEvent; ordinal: number; anchorKey?: string }[] = []
  // Normal (unmigrated) journals return their existing ordered rows.
  let ordinary: CanonicalConversationEvent[] | undefined
  const anchors = new Map<string, number>()
  for (let i = 0; i < live.length; i++) {
    const event = live[i]!
    const meta = canonicalRecoveryMetadata(event)
    if (!meta) {
      ordinary?.push(event)
      continue
    }
    ordinary ??= live.slice(0, i)
    const ordinal = typeof meta.pylonReplayOrdinal === 'number' ? meta.pylonReplayOrdinal : Number.MAX_SAFE_INTEGER
    const anchor = canonicalRecoveryAnchor(event, meta)
    const anchorKey = anchor && eventProjectionKey(anchor)
    if (anchorKey !== undefined) anchors.set(anchorKey, -1)
    recovered.push({ event, ordinal, anchorKey })
  }
  if (!ordinary) return live

  // Only the first occurrence can serve as an anchor, even when a later
  // occurrence is closer. Index requested keys once, including absent keys.
  let missing = anchors.size
  for (let i = 0; i < ordinary.length && missing > 0; i++) {
    const key = eventProjectionKey(ordinary[i]!)
    if (anchors.get(key) === -1) {
      anchors.set(key, i)
      missing--
    }
  }
  recovered.sort((left, right) => left.ordinal - right.ordinal)
  const merged: CanonicalConversationEvent[] = []
  const append = (event: CanonicalConversationEvent) => merged.push({ ...event, sequence: merged.length + 1 })
  let cursor = 0
  for (const { event, anchorKey } of recovered) {
    const position = anchorKey === undefined ? -1 : (anchors.get(anchorKey) ?? -1)
    while (cursor < position) append(ordinary[cursor++]!)
    append(event)
    // A matching recovered event is now in the emitted prefix. Subsequent
    // insertions targeting its key must stay at the current insertion floor.
    if (anchors.size) anchors.delete(eventProjectionKey(event))
  }
  while (cursor < ordinary.length) append(ordinary[cursor++]!)
  return merged
}

/** 内置投影实现（core.projector.canonicalMessage 与无插件回退共用）。 */
export function projectMessagesFromCanonicalBuiltin(events: readonly CanonicalConversationEvent[]): Message[] {
  const sorted = effectiveCanonicalProjectionEvents(events)
  return projectCanonicalMessages(sorted, {
    toolInputSummary: (title, rawInput) => getToolSummary(title, rawInput),
  })
}

/** 优先走 Plugin Service Registry 中的 projector，独立工具路径回退 builtin。 */
export function projectMessagesFromCanonical(events: readonly CanonicalConversationEvent[]): Message[] {
  const projector = resolveActiveCanonicalMessageProjector()
  if (!projector) return projectMessagesFromCanonicalBuiltin(events)
  const effective = effectiveCanonicalProjectionEvents(events)
  return projector.project(effective as readonly unknown[]) as Message[]
}
