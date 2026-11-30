/**
 * B-03：legacy Message projection 的纯语义规则。
 *
 * 这里只描述 canonical event → Message[] 的状态变换，不拥有 load/generation、
 * cancel、usage 或任何 renderer/store/sink 依赖。adapter 通过 `toolInputSummary`
 * 注入工具摘要策略，保证规则本身可在 live、replay、restart 三条路径复用。
 */
import type { Message } from '../chat/messageTypes'
import type { OptionalChatEventIdentity } from '../../infrastructure/acp/chatContracts'
import { resolveChunkAppend } from './chunkMerge.ts'
import type { CanonicalConversationEvent } from './eventSchema.ts'
import { toolFieldsFromCanonical } from './toolProjection.ts'

export interface MessageProjectionState {
  messages: Message[]
  /** user/assistant/reasoning 消息 id 使用的逻辑序号；工具卡不消耗序号。 */
  sequence: number
}

export interface MessageProjectionRulesOptions {
  /** 将 canonical tool input 转成 legacy Message.toolInput 的展示摘要。 */
  toolInputSummary?: (title: string, rawInput: unknown, toolKind?: string) => string
  /** 默认保留既有时间格式；测试或其它 adapter 可注入稳定格式化。 */
  timeFormatter?: (event: CanonicalConversationEvent) => string
}

function textOf(event: CanonicalConversationEvent): string | undefined {
  const payload = event.typedPayload as { text?: string } | undefined
  return typeof payload?.text === 'string' ? payload.text : undefined
}

function identityOf(event: CanonicalConversationEvent): OptionalChatEventIdentity | undefined {
  const identity = event.identity
  if (!identity) return undefined
  const mapped: OptionalChatEventIdentity = {}
  if (identity.messageId !== undefined) mapped.messageId = identity.messageId
  if (identity.turnId !== undefined) mapped.turnId = identity.turnId
  if (identity.toolCallId !== undefined) mapped.toolCallId = identity.toolCallId
  return Object.keys(mapped).length > 0 ? mapped : undefined
}

function timeOf(event: CanonicalConversationEvent): string {
  const value = event.receivedAt ?? event.occurredAt
  const parsed = new Date(value)
  return Number.isNaN(parsed.getTime()) ? '' : parsed.toLocaleTimeString()
}

function settledMessage(message: Message): Message {
  if (!message.running) return message
  return message.role === 'tool'
    ? { ...message, running: false, toolStatus: message.toolStatus || 'completed' }
    : { ...message, running: false }
}

/** 终态事件统一清除 running；running tool 没有 status 时补 completed。 */
export function settleMessages(messages: readonly Message[]): Message[] {
  return messages.map(settledMessage)
}

export function stringifyToolOutput(rawOutput: unknown): string {
  if (typeof rawOutput === 'string') return rawOutput
  const json = JSON.stringify(rawOutput, null, 2)
  return json ?? ''
}

function fallbackToolInput(rawInput: unknown): string {
  return typeof rawInput === 'string' ? rawInput.slice(0, 80) : ''
}

function toolInputSummary(
  title: string,
  rawInput: unknown,
  toolKind: string | undefined,
  options: MessageProjectionRulesOptions,
): string {
  return options.toolInputSummary?.(title, rawInput, toolKind) || fallbackToolInput(rawInput)
}

/** Private to one complete fold; indices are never stored on published messages. */
interface ReplayIndex {
  readonly tools: Map<string, number>
  readonly running: Set<number>
}

function settleState(state: MessageProjectionState, replay?: ReplayIndex): MessageProjectionState {
  if (!replay) return { ...state, messages: settleMessages(state.messages) }
  for (const index of replay.running) state.messages[index] = settledMessage(state.messages[index]!)
  replay.running.clear()
  return state
}

function appendMessage(
  state: MessageProjectionState, message: Message, sequence: number, replay?: ReplayIndex,
): MessageProjectionState {
  if (!replay) return { messages: [...state.messages, message], sequence }
  const index = state.messages.length
  state.messages.push(message)
  state.sequence = sequence
  if (message.role === 'tool') replay.tools.set(message.id, index)
  if (message.running) replay.running.add(index)
  return state
}

function updateTool(
  state: MessageProjectionState, id: string, update: (message: Message) => Message, replay?: ReplayIndex,
): MessageProjectionState | undefined {
  if (!replay) {
    if (!state.messages.some(message => message.id === id)) return undefined
    // The public single-frame API also accepts restored arrays with repeated ids.
    return { ...state, messages: state.messages.map(message => message.id === id ? update(message) : message) }
  }
  const index = replay.tools.get(id)
  if (index === undefined) return undefined
  const message = update(state.messages[index]!)
  state.messages[index] = message
  if (message.running) replay.running.add(index)
  else replay.running.delete(index)
  return state
}

/** 对单个 canonical event 应用 Message 语义；unknown/interaction 等事件保持 no-op。 */
export function reduceCanonicalMessageEvent(
  state: MessageProjectionState,
  event: CanonicalConversationEvent,
  options: MessageProjectionRulesOptions = {},
): MessageProjectionState {
  return applyMessageEvent(state, event, options)
}

function applyMessageEvent(
  state: MessageProjectionState,
  event: CanonicalConversationEvent,
  options: MessageProjectionRulesOptions,
  replay?: ReplayIndex,
): MessageProjectionState {
  const formatTime = options.timeFormatter ?? timeOf

  switch (event.eventType) {
    case 'user.message': {
      const text = textOf(event)
      if (text === undefined) return state
      const settled = settleState(state, replay)
      const sequence = state.sequence + 1
      const identity = identityOf(event)
      return appendMessage(settled, {
        id: `user-${sequence}`,
        role: 'user',
        // #253②：sender 用角色标签而非 owner 键——localSessionId（local:{id}）是内部
        // 路由标识，不应出现在消息元数据里；归属已由 agentId/owner 承载。
        sender: 'user',
        content: text,
        time: formatTime(event),
        agentId: event.owner.agentId,
        running: false,
        ...(identity ? { externalIdentity: identity } : {}),
      }, sequence, replay)
    }

    case 'assistant.text.delta':
    case 'assistant.thinking.delta':
    case 'assistant.text.delta.batch':
    case 'assistant.thinking.delta.batch': {
      // #81 L1：sink 聚合行。run 内 chunk 同 role 同 identity ⇒ 折叠决策与逐 chunk
      // 一致，text 为精确拼接（typedPayload.text）；time 沿用 run 首条（行时间戳）。
      const text = textOf(event)
      if (text === undefined) return state
      const role = event.eventType === 'assistant.text.delta' || event.eventType === 'assistant.text.delta.batch'
        ? 'assistant'
        : 'reasoning'
      const last = state.messages[state.messages.length - 1]
      const identity = identityOf(event)
      const append = resolveChunkAppend({
        lastRole: last?.role,
        incomingRole: role,
        lastIdentity: last?.externalIdentity,
        incomingIdentity: identity,
      })
      if (last && append.shouldAppend) {
        const messages = replay ? state.messages : state.messages.slice()
        messages[messages.length - 1] = {
          ...last,
          content: last.content + text,
          ...(append.identity ? { externalIdentity: append.identity } : {}),
        }
        return replay ? state : { ...state, messages }
      }
      const sequence = state.sequence + 1
      return appendMessage(state, {
        id: `${role === 'assistant' ? 'msg' : 'thought'}-${sequence}`,
        role,
        // #253②：'peri' 是 Peri 单 Agent 时代的硬编码遗物，任何 provider 的
        // assistant/reasoning 行都标 peri；归位为角色标签，Agent 归属看 agentId。
        sender: 'assistant',
        content: text,
        time: formatTime(event),
        running: false,
        agentId: event.owner.agentId,
        ...(identity ? { externalIdentity: identity } : {}),
      }, sequence, replay)
    }

    case 'tool.call.started': {
      const toolCallId = event.identity?.toolCallId
      if (!toolCallId) return state
      const tool = toolFieldsFromCanonical(event)
      const title = tool.title || '?'
      const rawInput = tool.rawInput
      const inputStr = toolInputSummary(title, rawInput, tool.kind, options)
      const updated = updateTool(state, `tool-${toolCallId}`, message => ({
        ...message,
        toolName: title,
        sender: `tool:${title}`,
        toolKind: tool.kind ?? message.toolKind,
        toolInput: inputStr,
        contentBlocks: tool.contentBlocks as Message['contentBlocks'],
        rawInput,
        clientGeneration: event.clientGeneration,
      }), replay)
      if (updated) return updated
      return appendMessage(state, {
        id: `tool-${toolCallId}`,
        role: 'tool',
        sender: `tool:${title}`,
        content: '',
        time: formatTime(event),
        agentId: event.owner.agentId,
        toolName: title,
        toolInput: inputStr,
        toolKind: tool.kind,
        contentBlocks: tool.contentBlocks as Message['contentBlocks'],
        rawInput,
        clientGeneration: event.clientGeneration,
        running: true,
        externalIdentity: { toolCallId },
      }, state.sequence, replay)
    }

    case 'tool.call.updated':
    case 'tool.call.completed':
    case 'tool.call.failed': {
      const toolCallId = event.identity?.toolCallId
      if (!toolCallId) return state
      const tool = toolFieldsFromCanonical(event)
      const outputStr = stringifyToolOutput(tool.rawOutput)
      const lines = outputStr ? outputStr.split(/\n/).filter(line => line.trim()).length : 0
      const updated = updateTool(state, `tool-${toolCallId}`, message => ({
        ...message,
        toolOutput: outputStr,
        toolOutputLines: lines,
        toolStatus: tool.status,
        toolKind: tool.kind ?? message.toolKind,
        contentBlocks: (tool.contentBlocks ?? message.contentBlocks) as Message['contentBlocks'],
        rawOutput: tool.rawOutput !== undefined ? tool.rawOutput : message.rawOutput,
        clientGeneration: event.clientGeneration,
        running: false,
      }), replay)
      if (updated) return updated
      return appendMessage(state, {
        id: `tool-${toolCallId}`,
        role: 'tool',
        sender: 'tool:?',
        content: '',
        time: formatTime(event),
        agentId: event.owner.agentId,
        toolName: '?',
        toolOutput: outputStr,
        toolOutputLines: lines,
        toolKind: tool.kind,
        contentBlocks: tool.contentBlocks as Message['contentBlocks'],
        toolStatus: tool.status,
        rawOutput: tool.rawOutput,
        clientGeneration: event.clientGeneration,
        running: false,
        externalIdentity: { toolCallId },
      }, state.sequence, replay)
    }

    case 'turn.completed':
    case 'turn.failed':
      return settleState(state, replay)

    default:
      return state
  }
}

/** 从已排序/筛选的 canonical stream 生成 legacy Message[]。 */
export function projectCanonicalMessages(
  events: readonly CanonicalConversationEvent[],
  options: MessageProjectionRulesOptions = {},
): Message[] {
  let state: MessageProjectionState = { messages: [], sequence: 0 }
  const replay: ReplayIndex = { tools: new Map(), running: new Set() }
  for (const event of events) state = applyMessageEvent(state, event, options, replay)
  return state.messages
}

function isOptimisticUserEvent(event: CanonicalConversationEvent): boolean {
  if (event.eventType !== 'user.message' || !event.rawPayload || typeof event.rawPayload !== 'object') return false
  const root = event.rawPayload as { update?: unknown; params?: { update?: unknown } }
  const update = root.update ?? root.params?.update
  if (!update || typeof update !== 'object') return false
  const meta = (update as { _meta?: unknown })._meta
  return Boolean(meta && typeof meta === 'object' && (meta as { pylonOptimisticUser?: unknown }).pylonOptimisticUser === true)
}

function userProjectionKey(event: CanonicalConversationEvent): string | undefined {
  if (event.eventType !== 'user.message') return undefined
  const text = (event.typedPayload as { text?: unknown } | undefined)?.text
  return typeof text === 'string' ? text : undefined
}

/** 保留 optimistic 行的原位置，隐藏随后到达的 kernel user echo。 */
export function reconcileOptimisticUserEvents(
  events: readonly CanonicalConversationEvent[],
): CanonicalConversationEvent[] {
  const optimisticCounts = new Map<string, number>()
  for (const event of events) {
    if (!isOptimisticUserEvent(event)) continue
    const key = userProjectionKey(event)
    if (key !== undefined) optimisticCounts.set(key, (optimisticCounts.get(key) ?? 0) + 1)
  }
  return events.filter(event => {
    if (isOptimisticUserEvent(event)) return true
    const key = userProjectionKey(event)
    if (key === undefined) return true
    const count = optimisticCounts.get(key) ?? 0
    if (count <= 0) return true
    optimisticCounts.set(key, count - 1)
    return false
  })
}

