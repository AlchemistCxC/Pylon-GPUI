/**
 * searchService — 跨会话搜索统一入口。
 *
 * A1-c P5/B6 + #445：Tauri 模式两阶段 canonical 搜索——后端 evt_search 在
 * raw/typed payload + eventType 上 LIKE 出**命中行**（owner 定位 + sequence，limit 50），
 * 前端按 owner 分组后对命中行分批经 `evt_search_rows` 拉行 → projectMessagesFromCanonical
 * → 消息文本精确复核。匹配与命中同源（投影复核），IPC 从「候选 owner 全量流」降为
 * 「命中行集」。browser 模式回退本地快照扫描（snapshotSearch）。
 */
import { IS_TAURI } from '../../infrastructure/tauri/env.ts'
import { useIdentityStore, type Session } from '../identity/identityStore.ts'
import { getMessageSearchSource } from '../chat/messageSearchIndex.ts'
import { toCanonicalOwnerKey } from '../events/eventSchema.ts'
import { projectMessagesFromCanonical } from '../events/messageProjection.ts'
import {
  loadCanonicalSearchRows,
  tauriCanonicalEventRepository,
  type CanonicalEventSearchHit,
} from '../../infrastructure/events/canonicalEventRepository.ts'
import { collectSnapshotKeys, snapshotSearch, type SnapshotSearchResult } from './snapshotSearch.ts'
import { createSearchSnippetMatcher } from './searchSnippet.ts'
import type { SearchProvider } from '../../contracts/searchProvider.ts'
import { getPluginServiceRegistry } from '../../plugin-runtime/runtimeServices.ts'

/** 单次搜索返回上限（同 limit 语义；达上限视为截断）。 */
export const BACKEND_SEARCH_LIMIT = 50

/** UI 搜索命中：统一形状（含 owner agentId 供 owner-aware 导航）。 */
export type SearchHitUi = SnapshotSearchResult & { agentId?: string; snippet: string }

/** Tauri 模式：命中行两阶段搜索（内置实现，core.search.tauri 包装）。 */
export async function searchAllMessagesTauri(query: string): Promise<{ results: SearchHitUi[]; truncated: boolean }> {
  const needle = query.trim()
  if (!needle) return { results: [], truncated: false }
  const sessions = useIdentityStore.getState().sessions
  const repository = tauriCanonicalEventRepository()
  const hits: CanonicalEventSearchHit[] = await repository.searchHits(needle, BACKEND_SEARCH_LIMIT)
  if (hits.length === 0) return { results: [], truncated: false }
  const sequencesByOwner = new Map<string, number[]>()
  for (const hit of hits) {
    const ownerKey = toCanonicalOwnerKey(hit)
    const sequences = sequencesByOwner.get(ownerKey)
    if (sequences) sequences.push(hit.sequence)
    else sequencesByOwner.set(ownerKey, [hit.sequence])
  }
  const sessionByOwner = new Map<string, Session>()
  for (const session of sessions) {
    const key = toCanonicalOwnerKey({
      profileId: session.profileId, agentId: session.agentId, localSessionId: session.source,
    })
    if (sequencesByOwner.has(key)) sessionByOwner.set(key, session)
  }
  const results: SearchHitUi[] = []
  const snippetFor = createSearchSnippetMatcher(needle)
  for (const [ownerKey, sequences] of sequencesByOwner) {
    const session = sessionByOwner.get(ownerKey)
    if (!session) continue
    const rows = await loadCanonicalSearchRows(ownerKey, sequences)
    const messages = projectMessagesFromCanonical(rows)
    for (const message of messages) {
      const snippet = snippetFor(getMessageSearchSource(message))
      if (snippet === undefined) continue
      // IDs belong to this partial projection. Navigation passes the query to
      // the full conversation search instead of treating these IDs as anchors.
      results.push({
        sessionId: session.id,
        messageId: message.id,
        snippet,
        time: message.time,
        agentId: session.agentId,
      })
      if (results.length >= BACKEND_SEARCH_LIMIT) {
        return { results, truncated: true }
      }
    }
  }
  return { results, truncated: false }
}

/** browser 模式：本地快照扫描（内置实现，core.search.snapshot 包装）。 */
export async function searchAllMessagesSnapshot(query: string): Promise<{ results: SearchHitUi[]; truncated: boolean }> {
  const needle = query.trim()
  if (!needle) return { results: [], truncated: false }
  const { results, truncated } = snapshotSearch(localStorage, needle, collectSnapshotKeys())
  return { results, truncated }
}

/** 无插件回退：按运行时环境选择内置实现。 */
export async function searchAllMessagesBuiltin(query: string): Promise<{ results: SearchHitUi[]; truncated: boolean }> {
  return IS_TAURI ? searchAllMessagesTauri(query) : searchAllMessagesSnapshot(query)
}

/**
 * 跨会话搜索（统一入口）。旧响应不覆盖新 query 由调用方（SearchSheetView）用
 * request generation 保证。
 */
export async function searchAllMessages(query: string): Promise<{ results: SearchHitUi[]; truncated: boolean }> {
  const providers = getPluginServiceRegistry().list<SearchProvider>('search')
  const mode = IS_TAURI ? 'tauri' : 'browser'
  const provider = providers.find(candidate => candidate.mode === mode)
    ?? providers.find(candidate => candidate.mode === 'all')
  if (!provider) return searchAllMessagesBuiltin(query)
  const result = await provider.search(query)
  return { results: result.results as SearchHitUi[], truncated: result.truncated }
}
