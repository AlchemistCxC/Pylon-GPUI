/** @jsxImportSource solid-js */
import { For, Index, Show, createEffect, createSignal, createUniqueId, onCleanup, onMount, type Accessor, type JSX } from 'solid-js'
import {
  parseSlashCommand,
  type CommandSuggestion,
} from '../../../domains/chat/commandRegistry.ts'
import { subscribePluginCommands } from '../../../application/commandSetResolver.ts'
import type { WorkbenchAttachment } from '../../../domains/workbench/workbenchCommandFacade.ts'
import { createSessionUiSignal } from '../adapters/sessionUiSignal.solid.tsx'
import { useSolidWorkbench } from '../SolidWorkbenchContext.solid.tsx'
import { ASSIST_PREDICTION_CONSUMED_KEY } from '../../../domains/workbench/session/assistPrediction.ts'
import { createCommandPaletteModel, resolvePaletteKeyAction } from './createCommandPaletteModel.solid.tsx'
import { createInputPredictionController } from './createInputPredictionController.solid.tsx'
import type { InputPredictionProvider } from '../../../infrastructure/prediction/inputPredictionProvider.ts'
import { attachmentsFromPaths, attachmentNameForPath, cacheClipboardImage, clipboardImages, subscribeAttachmentDrop } from '../../../infrastructure/tauri/attachmentPicker.ts'
import { getFontContributionRegistry } from '../../../plugin-runtime/runtimeServices.ts'
import { ArrowUp, ListPlus, Paperclip } from 'lucide'
import { LucideIcon } from '../../../components/LucideIcon.solid.tsx'

const SUBMIT_ACTIONS = {
  send: { label: '提交消息', title: '发送 · Enter', icon: 'ArrowUp', node: ArrowUp },
  queue: { label: '加入发送队列', title: '加入发送队列', icon: 'ListPlus', node: ListPlus },
  stop: { label: '停止当前生成', title: '停止当前生成', icon: 'Square', node: undefined },
} as const

export interface QueuedWorkbenchMessage {
  id: number
  text: string
  editing: boolean
  attachments?: readonly WorkbenchAttachment[]
}

interface EmptyComposer {
  before?: JSX.Element
  onSubmit: (text: string, attachments: readonly WorkbenchAttachment[]) => Promise<boolean>
  submitting?: Accessor<boolean>
  submitLabel?: Accessor<string>
  error?: Accessor<string>
  dismissError?: () => void
}

export interface SolidInputBarProps {
  disabled?: boolean
  /** Optional LLM provider; requests are debounced, cancellable and rate limited. */
  predictionProvider?: InputPredictionProvider
  /** Empty-state configuration. The input DOM stays mounted while a session is created. */
  empty?: EmptyComposer | Accessor<EmptyComposer | undefined>
}

export function SolidInputBar(props: SolidInputBarProps) {
  const workbench = useSolidWorkbench()
  const sessionId = () => workbench.input().sessionId
  const appearance = () => workbench.appearanceSnapshot()
  const runtime = () => workbench.runtimeSnapshot()
  const [draft, setDraft] = createSessionUiSignal(workbench.sessionUi, sessionId, 'draft', '')
  const [queue, setQueue] = createSessionUiSignal<QueuedWorkbenchMessage[]>(workbench.sessionUi, sessionId, 'queued-messages', [])
  const [history] = createSessionUiSignal<string[]>(workbench.sessionUi, sessionId, 'input-history', [])
  const [historyIndex, setHistoryIndex] = createSessionUiSignal(workbench.sessionUi, sessionId, 'input-history-index', -1)
  const [attachments, setAttachments] = createSessionUiSignal<readonly WorkbenchAttachment[]>(workbench.sessionUi, sessionId, 'attachments', [])
  const [sendError, setSendError] = createSessionUiSignal(workbench.sessionUi, sessionId, 'input-error', '')
  const [dismissedBindingError, setDismissedBindingError] = createSessionUiSignal(
    workbench.sessionUi, sessionId, 'dismissed-binding-error', '',
  )
  const [queueSendingSessions, setQueueSendingSessions] = createSignal<ReadonlySet<string>>(new Set())
  const [pickingAttachments, setPickingAttachments] = createSignal(false)
  const [pasteBySession, setPasteBySession] = createSignal(new Map<string | null, Promise<void>>())
  const savingPaste = () => pasteBySession().has(sessionId())
  let clipboardWrites = Promise.resolve()
  const paletteId = `commands-${createUniqueId()}`
  let disposed = false
  onCleanup(() => { disposed = true })
  // #394：原生预测的消费标记（per-session）——接受/拒绝后输入框 ghost 收敛。
  const [consumedPrediction, setConsumedPrediction] = createSessionUiSignal(workbench.sessionUi, sessionId, ASSIST_PREDICTION_CONSUMED_KEY, '')
  let textarea: HTMLTextAreaElement | undefined
  let inputBar: HTMLDivElement | undefined
  let composing = false
  let historyDraft = ''
  let autoQueueSessionId: string | null | undefined
  let autoQueueArmed = false
  const emptyState = () => typeof props.empty === 'function' ? props.empty() : props.empty
  const isDisabled = () => Boolean(props.disabled || emptyState()?.submitting?.())
  const bindingHint = () => workbench.input().bindingHint
  const bindingError = () => {
    const hint = bindingHint()
    return hint?.error ? hint.text : ''
  }
  const errorMessage = () => sendError() || emptyState()?.error?.()
    || (bindingError() === dismissedBindingError() ? '' : bindingError())
  const dismissError = () => {
    if (sendError()) setSendError('')
    else if (emptyState()?.error?.()) emptyState()?.dismissError?.()
    else setDismissedBindingError(bindingError())
    if (!isDisabled()) textarea?.focus()
  }

  createEffect(() => {
    const previous = dismissedBindingError()
    if (previous && previous !== bindingError()) setDismissedBindingError('')
  })

  const resizeInput = () => {
    if (!textarea || disposed) return
    const slot = textarea.closest<HTMLElement>('.cc-input-slot')
    if (!slot) return
    const styles = getComputedStyle(slot)
    const flowLayout = styles.getPropertyValue('--cc-input-flow').trim() === '1'
    const themedHeight = Number.parseFloat(styles.getPropertyValue('--cc-input-height')) || textarea.clientHeight || 40
    const staticHeight = flowLayout ? Math.max(60, themedHeight) : themedHeight
    const controlCenter = slot.closest<HTMLElement>('.control-center')
    // ★ #266 刀10：原先命令行有一次提前 `return`（清空高度 ⇒ 冻在 CSS 的 22px）。
    //   那个 `return` 随 `cliOverflowMode` 字段退场 —— 命令行现在也走「随内容增高」这一套：
    //   底边不动、上边延伸、3 倍静态高封顶、超出后内部滚动（不显示滚动条）。
    const maxHeight = staticHeight * 3
    textarea.style.height = 'auto'
    const contentHeight = Math.max(textarea.scrollHeight, staticHeight)
    const nextHeight = Math.min(maxHeight, Math.max(staticHeight, contentHeight))
    // Classic uses a fixed slot. Reserve one scrollable attachment row while
    // the editor keeps its own three-times-static-height limit.
    const attachmentHeight = attachments().length
      ? Number.parseFloat(styles.getPropertyValue('--cc-attachment-strip-height')) || 0
      : 0
    const slotHeight = nextHeight + attachmentHeight
    slot.style.height = flowLayout ? 'auto' : `${slotHeight}px`
    const extraHeight = slotHeight - staticHeight
    if (!flowLayout && extraHeight > 0) controlCenter?.style.setProperty('--cc-input-extra-height', `${extraHeight}px`)
    else controlCenter?.style.removeProperty('--cc-input-extra-height')
    textarea.style.height = flowLayout ? `${nextHeight}px` : '100%'
    textarea.style.maxHeight = `${maxHeight}px`
    textarea.style.overflowY = contentHeight > maxHeight ? 'auto' : 'hidden'
    if (inputBar) inputBar.dataset.expanded = String(nextHeight > staticHeight)
  }

  createEffect(() => {
    const inputHeight = appearance().inputHeight
    const inputFontSize = appearance().inputFontSize
    const inputLineHeight = appearance().inputLineHeight
    // CC-21：输入栏字体（独立选择，或跟随态下消息字体的连带变化）改变字宽 ⇒ 立即重测高度。
    const inputFontFamily = appearance().inputFontFamily
    const currentDraft = draft()
    void inputHeight
    void inputFontSize
    void inputLineHeight
    void inputFontFamily
    void currentDraft
    void attachments().length
    queueMicrotask(resizeInput)
  })
  onMount(() => queueMicrotask(resizeInput))

  onMount(() => {
    const slot = textarea?.closest<HTMLElement>('.cc-input-slot')
    if (!slot || typeof ResizeObserver === 'undefined') return
    let previousWidth = -1
    let previousFlow = ''
    const observer = new ResizeObserver(() => {
      const width = slot.getBoundingClientRect().width
      const styles = getComputedStyle(slot)
      const flow = styles.getPropertyValue('--cc-input-flow') + styles.getPropertyValue('--cc-attachment-strip-height')
      if (width === previousWidth && flow === previousFlow) return
      previousWidth = width
      previousFlow = flow
      resizeInput()
    })
    observer.observe(slot)
    onCleanup(() => observer.disconnect())
  })

  // CC-21：字体资源与贡献变化会在字段值不变时改变字宽（插件字体加载完成/贡献撤下/恢复）
  // ⇒ 订阅字体注册表与 document.fonts，变化后重测。监听只在挂载时注册一次（不随输入字符
  // 重注册）；resizeInput 只写内联样式、不回头触发字体事件，无空转环。卸载即解订，
  // 迟到的 fonts.ready 不再触碰已卸载节点。
  onMount(() => {
    const remeasure = () => queueMicrotask(resizeInput)
    const registry = getFontContributionRegistry()
    const unsubscribeRegistry = registry.subscribe(remeasure)
    const fonts = typeof document !== 'undefined' ? document.fonts : undefined
    fonts?.addEventListener('loadingdone', remeasure)
    fonts?.addEventListener('loadingerror', remeasure)
    let disposed = false
    void fonts?.ready.then(() => { if (!disposed) remeasure() })
    onCleanup(() => {
      disposed = true
      unsubscribeRegistry()
      fonts?.removeEventListener('loadingdone', remeasure)
      fonts?.removeEventListener('loadingerror', remeasure)
    })
  })

  // ── 命令面板模型（#520 拆出：过滤/分层/环选/键位判定，见 createCommandPaletteModel.solid.tsx）──
  const [commandRevision, setCommandRevision] = createSignal(0)
  const palette = createCommandPaletteModel({
    draft,
    sessionCommands: () => runtime().document?.session?.commands ?? [],
    commandRevision,
  })
  // 展开后列表可能高于面板：键盘选中的行必须可见（否则是「选中了但看不见」）。
  createEffect(() => {
    const index = palette.activeIndex()
    if (!draft().trimStart().startsWith('/')) return
    const rows = inputBar?.querySelectorAll('.command-palette .cmd-item')
    rows?.[index]?.scrollIntoView({ block: 'nearest' })
  })
  // ── 三源预测控制器（#520 拆出：history/native/llm 仲裁 + scheduler 接线）────────
  const predictionController = createInputPredictionController({
    sessionId,
    runtime,
    sessionSource: () => workbench.input().sessionSource ?? null,
    draft,
    history,
    hasAttachments: () => attachments().length > 0,
    active: () => !workbench.paused() && workbench.input().visibility !== 'background' && !workbench.input().replayReadonly,
    hasActiveSuggestions: () => palette.visibleSuggestions().length > 0,
    consumed: consumedPrediction,
    consume: key => setConsumedPrediction(key),
    provider: props.predictionProvider,
  })
  const placeholder = () => emptyState() ? '描述你想完成的事…' : '继续对话，输入 / 查看命令…'

  onMount(() => {
    textarea?.focus()
    const unsubscribeCommands = subscribePluginCommands(() => setCommandRevision(value => value + 1))
    const sendFromWidget = () => void send()
    const resetEmptyDraft = () => {
      if (!emptyState()) return
      setDraft('')
      setAttachments([])
      setSendError('')
      queueMicrotask(() => textarea?.focus())
    }
    window.addEventListener('pylon:solid-input-send', sendFromWidget)
    window.addEventListener('pylon:new-session', resetEmptyDraft)
    // #699：把文件拖进输入区即添加附件。落点判定用输入区矩形；Tauri 端口不可用
    //（浏览器预览/单测）时整段跳过，不影响既有输入行为。
    const unsubscribeDrop = subscribeAttachmentDrop((paths, point) => {
      if (!inputBar || isDisabled()) return
      const scale = window.devicePixelRatio || 1
      const rect = inputBar.getBoundingClientRect()
      const x = point.x / scale
      const y = point.y / scale
      if (x < rect.left || x > rect.right || y < rect.top || y > rect.bottom) return
      const picked = attachmentsFromPaths(paths)
      if (picked.length === 0) return
      setAttachments(previous => mergeAttachments(previous, picked))
    })
    onCleanup(() => {
      unsubscribeDrop()
      unsubscribeCommands()
      window.removeEventListener('pylon:solid-input-send', sendFromWidget)
      window.removeEventListener('pylon:new-session', resetEmptyDraft)
    })
  })

  createEffect(() => {
    const error = sendError()
    const id = sessionId()
    if (!error || !id) return
    // A first-prompt failure can arrive after the empty composer has switched
    // to its session namespace. Restore keyboard focus only if the user is
    // still on that same session and the input is usable.
    queueMicrotask(() => {
      if (id === sessionId() && sendError() && !isDisabled()) textarea?.focus()
    })
  })

  const recordHistory = (text: string, ui: ReturnType<typeof workbench.sessionUi.capture>) => {
    ui.update<string[]>('input-history', [], previous => [...previous.filter(item => item !== text), text].slice(-50))
    ui.set('input-history-index', -1)
  }

  const runSlashCommand = async (text: string): Promise<boolean> => {
    const parsed = parseSlashCommand(text)
    if (!parsed) return false
    const id = sessionId()
    if (!id) return false
    switch (parsed.name) {
      case '/model': {
        if (!parsed.args.trim()) throw new Error('请输入模型名称')
        const result = await workbench.commands.setModel(id, parsed.args.trim())
        if (!result.ok) throw new Error(result.error || '模型切换失败')
        return true
      }
      case '/mode': {
        if (!parsed.args.trim()) throw new Error('请输入权限模式')
        const result = await workbench.commands.setMode(id, parsed.args.trim())
        if (!result.ok) throw new Error(result.error || '权限模式切换失败')
        return true
      }
      case '/new':
        await workbench.commands.createSession()
        return true
      case '/compact': {
        const result = await workbench.commands.compact(id)
        if (!result.ok) throw new Error(result.error || '压缩失败')
        return true
      }
      case '/export': {
        const result = await workbench.commands.exportSession(id, { format: 'markdown' })
        if (!result.ok) throw new Error(result.error || '导出失败')
        return true
      }
      case '/clear': {
        const result = await workbench.commands.clearSession(id)
        if (!result.ok) throw new Error(result.error || '清屏失败')
        return true
      }
      default:
        return false
    }
  }

  const sendText = async (
    text: string,
    messageAttachments: readonly WorkbenchAttachment[] = attachments(),
    clearComposer = true,
  ): Promise<boolean> => {
    if (isDisabled()) return false
    const id = sessionId()
    const normalized = text.trim()
    if (!normalized) return false
    const wasEmptySession = !id
    if (wasEmptySession && emptyState()) {
      const ok = await emptyState()!.onSubmit(normalized, messageAttachments)
      if (ok && clearComposer) {
        // createSession may select the new session before this continuation
        // resumes. Do not route the empty-state cleanup into the new session's
        // namespace; an async first-prompt failure may need to restore this
        // exact draft for retry.
        if (!wasEmptySession || !sessionId()) {
          setDraft('')
          setAttachments([])
        }
      }
      if (!ok) queueMicrotask(() => textarea?.focus())
      return ok
    }
    if (!id) return false
    const ui = workbench.sessionUi.capture(id)
    const shouldRunSlashCommand = normalized.startsWith('/') && palette.visibleSuggestions().length > 0
    let clearedDraft = false
    let clearedAttachments = false
    if (clearComposer) {
      ui.update('draft', '', current => {
        if (current !== text) return current
        clearedDraft = true
        return ''
      })
      ui.update<readonly WorkbenchAttachment[]>('attachments', [], current => {
        if (!sameAttachments(current, messageAttachments)) return current
        clearedAttachments = true
        return []
      })
    }
    try {
      const handled = shouldRunSlashCommand
        ? await runSlashCommand(normalized)
        : false
      if (!handled) {
        const result = await workbench.commands.send(id, {
          text: normalized,
          attachments: messageAttachments,
        })
        if (result.status === 'rejected') throw new Error(result.error || '发送失败')
      }
      recordHistory(normalized, ui)
      ui.set('input-error', '')
      if (sessionId() === id) palette.resetIndex()
      return true
    } catch (error) {
      if (clearComposer && clearedDraft && ui.get('draft', '') === '') {
        ui.set('draft', text)
        if (clearedAttachments && ui.get<readonly WorkbenchAttachment[]>('attachments', []).length === 0) {
          ui.set('attachments', messageAttachments)
        }
      }
      ui.set('input-error', error instanceof Error ? error.message : String(error))
      return false
    }
  }

  const enqueue = (text: string) => {
    const normalized = text.trim()
    if (!normalized) return
    const queuedAttachments = attachments()
    setQueue(previous => [...previous, {
      id: Math.max(0, ...previous.map(item => item.id)) + 1,
      text: normalized,
      editing: false,
      attachments: queuedAttachments,
    }])
    setDraft('')
    setAttachments([])
    setSendError('')
  }

  const sendQueued = async (item: QueuedWorkbenchMessage): Promise<boolean> => {
    const id = sessionId()
    if (!id) return false
    if (queueSendingSessions().has(id)) return false
    setQueueSendingSessions(previous => new Set([...previous, id]))
    const ui = workbench.sessionUi.capture(id)
    try {
      if (await sendText(item.text, item.attachments ?? [], false)) {
        ui.update<QueuedWorkbenchMessage[]>('queued-messages', [], previous => previous.filter(current => current.id !== item.id))
        return true
      }
      return false
    } finally {
      setQueueSendingSessions(previous => new Set([...previous].filter(session => session !== id)))
    }
  }

  createEffect(() => {
    const id = sessionId()
    const snapshot = runtime()
    // Session selection and its runtime projection may arrive in separate updates.
    if (snapshot.sessionId !== id && snapshot.sessionId !== workbench.input().sessionSource) return
    const generating = snapshot.generating
    const first = queue()[0]
    const sending = id ? queueSendingSessions().has(id) : false
    if (id !== autoQueueSessionId) {
      autoQueueSessionId = id
      autoQueueArmed = generating || Boolean(first)
    }
    if (generating) {
      autoQueueArmed = true
      return
    }
    if (!id || !autoQueueArmed || sending || !first || first.editing) return
    autoQueueArmed = false
    void sendQueued(first)
  })

  /** Picker and clipboard completions belong to the draft that initiated them. */
  const attachmentReceiver = () => {
    const id = sessionId()
    const ui = id ? workbench.sessionUi.capture(id) : undefined
    return async (load: () => Promise<readonly WorkbenchAttachment[]>) => {
      if (disposed) return
      try {
        const picked = await load()
        if (disposed || picked.length === 0) return
        if (ui) ui.update<readonly WorkbenchAttachment[]>('attachments', [], previous => mergeAttachments(previous, picked))
        else if (sessionId() === id) setAttachments(previous => mergeAttachments(previous, picked))
      } catch (error) {
        if (disposed) return
        const message = `添加附件失败：${error instanceof Error ? error.message : String(error)}`
        if (ui) ui.set('input-error', message)
        else if (sessionId() === id) setSendError(message)
      }
    }
  }

  const attachFiles = async () => {
    if (isDisabled() || pickingAttachments()) return
    const id = sessionId()
    setPickingAttachments(true)
    try {
      await attachmentReceiver()(() => workbench.commands.attach(id ?? ''))
    } finally {
      if (!disposed) {
        setPickingAttachments(false)
        if (sessionId() === id && !isDisabled()) textarea?.focus()
      }
    }
  }

  const onPaste = (event: ClipboardEvent) => {
    if (isDisabled()) return
    const images = clipboardImages(event.clipboardData)
    if (images.length === 0) return
    if (!event.clipboardData?.types.includes('text/plain')) event.preventDefault()
    const id = sessionId()
    const receive = attachmentReceiver()
    const write = clipboardWrites.then(async () => {
      // A multi-image paste allocates at most one binary IPC buffer at a time.
      for (const image of images) await receive(async () => [await cacheClipboardImage(image)])
    })
    setPasteBySession(previous => new Map(previous).set(id, write))
    clipboardWrites = write.finally(() => {
      if (pasteBySession().get(id) !== write) return
      const pending = new Map(pasteBySession())
      pending.delete(id)
      setPasteBySession(pending)
    })
  }

  const removeAttachment = (id: string) => {
    setAttachments(previous => previous.filter(item => item.id !== id))
    queueMicrotask(() => textarea?.focus())
  }

  const send = async () => {
    if (isDisabled() || savingPaste()) return
    if (emptyState()) {
      await sendText(draft())
      return
    }
    if (runtime().generating) {
      enqueue(draft())
      return
    }
    await sendText(draft())
  }

  const cancel = async () => {
    if (isDisabled()) return
    const id = sessionId()
    if (!id) return
    const ui = workbench.sessionUi.capture(id)
    try {
      const result = await workbench.commands.cancel(id)
      if (result.status === 'rejected') ui.set('input-error', result.error || '取消失败')
    } catch (error) {
      ui.set('input-error', error instanceof Error ? error.message : String(error))
    }
  }

  const browseHistory = (direction: 'up' | 'down') => {
    const entries = history()
    if (entries.length === 0) return
    if (historyIndex() < 0) historyDraft = draft()
    const next = direction === 'up'
      ? Math.min(historyIndex() + 1, entries.length - 1)
      : Math.max(historyIndex() - 1, -1)
    setHistoryIndex(next)
    setDraft(next < 0 ? historyDraft : entries[entries.length - 1 - next] ?? '')
  }

  const canBrowseHistory = (direction: 'up' | 'down') => {
    if (history().length === 0 || !textarea || textarea.selectionStart !== textarea.selectionEnd) return false
    return direction === 'up'
      ? !textarea.value.slice(0, textarea.selectionStart).includes('\n')
      : !textarea.value.slice(textarea.selectionEnd).includes('\n')
  }

  const onKeyDown = (event: KeyboardEvent) => {
    // Composition keys belong to the input method, including Escape and candidate navigation.
    if (composing || event.isComposing || event.keyCode === 229) return
    if (savingPaste() && event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault()
      return
    }
    if (event.key === 'Escape' && runtime().generating) {
      event.preventDefault()
      void cancel()
      return
    }
    if (event.ctrlKey && (event.key === 'c' || event.key === 'C') && runtime().generating
      && textarea?.selectionStart === textarea?.selectionEnd && !window.getSelection()?.toString()) {
      event.preventDefault()
      void cancel()
      return
    }
    // 命令面板键位（#520：判定收敛进 createCommandPaletteModel，纯函数可单测）。
    const paletteAction = resolvePaletteKeyAction({
      key: event.key,
      shiftKey: event.shiftKey,
      composing,
      index: palette.activeIndex(),
      rows: palette.rows(),
      suggestions: palette.suggestions(),
      draft: draft(),
    })
    if (paletteAction) {
      event.preventDefault()
      if (paletteAction.type === 'toggle-layer') {
        palette.toggleLayer()
      } else if (paletteAction.type === 'apply') {
        // 中文命令的已输入参数由判定层带回（#327），这里只负责落草稿与聚焦。
        applySuggestion(paletteAction.suggestion, paletteAction.args)
      } else if (paletteAction.type === 'move') {
        palette.setIndex(paletteAction.index)
      }
      return
    }
    const currentPrediction = predictionController.prediction()
    const atEnd = !textarea || (textarea.selectionStart === textarea.value.length && textarea.selectionEnd === textarea.value.length)
    if (currentPrediction && (event.key === 'Tab' || (event.key === 'ArrowRight' && atEnd))) {
      event.preventDefault()
      setDraft(currentPrediction.text)
      // #394：接受＝消费该预测实例；新实例仍可进入输入框 ghost。
      if (currentPrediction.instanceKey) setConsumedPrediction(currentPrediction.instanceKey)
      predictionController.clearDismissed()
      setHistoryIndex(-1)
      textarea?.focus()
      return
    }
    // #394：退格即拒绝（代码补全语义）。空草稿上没有可删字符，这一击就是对建议说「不要」。
    if (currentPrediction && event.key === 'Backspace' && !draft()) {
      event.preventDefault()
      if (currentPrediction.instanceKey) setConsumedPrediction(currentPrediction.instanceKey)
      predictionController.dismiss(currentPrediction, draft())
      return
    }
    if (currentPrediction && event.key === 'Escape') {
      event.preventDefault()
      if (currentPrediction.instanceKey) setConsumedPrediction(currentPrediction.instanceKey)
      predictionController.dismiss(currentPrediction, draft())
      return
    }
    // 空草稿上按 Enter = 采纳并直接发出（ghost 与 llm 同形，键位语义保持一致）。
    if (currentPrediction && (currentPrediction.source === 'llm' || currentPrediction.source === 'native')
      && !draft() && event.key === 'Enter' && !event.shiftKey && !composing) {
      event.preventDefault()
      setDraft(currentPrediction.text)
      if (currentPrediction.instanceKey) setConsumedPrediction(currentPrediction.instanceKey)
      predictionController.clearDismissed()
      void sendText(currentPrediction.text)
      return
    }
    if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
      const direction = event.key === 'ArrowUp' ? 'up' : 'down'
      if (!canBrowseHistory(direction)) return
      event.preventDefault()
      browseHistory(direction)
      return
    }
    if (event.key === 'Escape' && historyIndex() >= 0) {
      event.preventDefault()
      setHistoryIndex(-1)
      setDraft(historyDraft)
      return
    }
    if (event.key === 'Enter' && !event.shiftKey && !composing) {
      event.preventDefault()
      void send()
    }
  }

  /** `typedArgs` = 用户已输入的参数（如 `/模型 deepseek` 的 `deepseek`）；缺省用提示串。 */
  const applySuggestion = (suggestion: CommandSuggestion, typedArgs?: string) => {
    const args = typedArgs?.trim() || suggestion.args.trim()
    setDraft(`${suggestion.cmd}${args ? ` ${args}` : ''} `)
    palette.resetIndex()
    textarea?.focus()
  }

  /** 点选/键盘补全共用：把草稿里已输入的参数一并带过去。 */
  const pickSuggestion = (suggestion: CommandSuggestion) => {
    applySuggestion(suggestion, parseSlashCommand(draft())?.args)
  }

  const submitAction = () => {
    if (!runtime().generating) return 'send'
    return draft().trim() ? 'queue' : 'stop'
  }
  const action = () => SUBMIT_ACTIONS[submitAction()]

  return (
    <div
      ref={inputBar}
      class={`input-bar input-variant-cli cli-mode${emptyState() ? ' input-empty' : ''}`}
      data-expanded="false"
    >
      {/* Empty state is intentionally quiet: the control-center itself already
          communicates the affordance, so keyboard-hint chrome would make the
          centered composer look like a second instruction panel. */}
      <Show when={errorMessage()}>{error => (
        <div class="input-error">
          <span class="input-error-message" role="alert">{error()}</span>
          <button type="button" class="input-error-dismiss" aria-label="关闭输入错误" title="关闭输入错误" onClick={dismissError}>
            <LucideIcon name="X" size={15} />
          </button>
        </div>
      )}</Show>
      <Show when={!errorMessage() && !bindingHint()?.error && bindingHint()}>{hint => (
        <div class="input-binding-status" role="status">{hint().text}</div>
      )}</Show>
      <Show when={!emptyState() && palette.rows().length > 0}>
        <div id={paletteId} class="command-palette" role="listbox" aria-label="命令建议">
          <For each={palette.rows()}>{(row, index) => (
            row.kind === 'toggle'
              ? <button
                  type="button"
                  role="option"
                  id={`${paletteId}-${index()}`}
                  aria-selected={index() === palette.activeIndex()}
                  tabIndex={-1}
                  aria-label={palette.showAll() ? '只看常用命令' : `显示全部命令，含内部 ${palette.hiddenInternalCount()} 条`}
                  class={`cmd-item cmd-toggle${index() === palette.activeIndex() ? ' active' : ''}`}
                  onClick={palette.toggleLayer}
                >
                  <span class="cmd-name">{palette.showAll() ? '只看常用命令' : `显示全部命令（含内部 ${palette.hiddenInternalCount()} 条）`}</span>
                </button>
              : <button
                  type="button"
                  role="option"
                  id={`${paletteId}-${index()}`}
                  tabIndex={-1}
                  aria-selected={index() === palette.activeIndex()}
                  class={`cmd-item${index() === palette.activeIndex() ? ' active' : ''}`}
                  onClick={() => pickSuggestion(row.suggestion)}
                >
                  <span class="cmd-name">{row.suggestion.cmd}{row.suggestion.args}</span>
                  <span class="cmd-info">{row.suggestion.info}</span>
                </button>
          )}</For>
        </div>
      </Show>
      <Show when={!emptyState() && appearance().inputShowHistoryHint && historyIndex() >= 0 && history().length > 0}>
        <div class="input-history-hint" aria-live="polite">
          历史记录 {historyIndex() + 1}/{history().length} · ↑/↓ 浏览 · Esc 返回草稿
        </div>
      </Show>
      <Show when={!emptyState() && queue().length > 0}>
        <div class="queued-message-list" aria-label="待发送消息">
          <div class="queued-message-title">待发送 · {queue().length}</div>
          <Index each={queue()}>{item => (
            <div class="queued-message" data-queue-id={item().id}>
              <Show when={item().editing} fallback={<span class="queued-message-text">{item().text}</span>}>
                <textarea
                  ref={element => queueMicrotask(() => element.focus())}
                  class="queued-message-editor"
                  value={item().text}
                  onInput={event => setQueue(previous => previous.map(current => current.id === item().id
                    ? { ...current, text: event.currentTarget.value }
                    : current))}
                  onKeyDown={event => {
                    if (event.key !== 'Escape') return
                    event.preventDefault()
                    const editButton = event.currentTarget.closest('.queued-message')
                      ?.querySelector<HTMLButtonElement>('.queued-message-actions button')
                    setQueue(previous => previous.map(current => current.id === item().id
                      ? { ...current, editing: false }
                      : current))
                    queueMicrotask(() => editButton?.focus())
                  }}
                  aria-label="编辑待发送消息"
                />
              </Show>
              <div class="queued-message-actions">
                <button type="button" onClick={() => setQueue(previous => previous.map(current => current.id === item().id ? { ...current, editing: !current.editing } : current))} aria-label={item().editing ? '完成编辑待发送消息' : '编辑待发送消息'}>{item().editing ? '完成' : '编辑'}</button>
                <button type="button" disabled={runtime().generating || item().editing || queueSendingSessions().has(sessionId() ?? '') || !item().text.trim()} onClick={() => void sendQueued(item())} aria-label="发送待发送消息">发送</button>
                <button type="button" onClick={() => setQueue(previous => previous.filter(current => current.id !== item().id))} aria-label="取消待发送消息">取消</button>
              </div>
            </div>
          )}</Index>
          <button type="button" class="queued-message-clear" onClick={() => setQueue([])}>清空队列</button>
        </div>
      </Show>
      <Show when={emptyState()?.before}>{content => <div class="input-empty-before">{content()}</div>}</Show>
      <Show when={attachments().length > 0}>
        <div class="input-attachments" aria-label="已添加附件">
          <For each={attachments()}>{item => (
            <span class="input-attachment" data-attachment-id={item.id}>
              <LucideIcon name="FileText" size={13} />
              <span class="input-attachment-name" title={item.path}>{item.name ?? attachmentNameForPath(item.path)}</span>
              <button
                type="button"
                class="input-attachment-remove"
                aria-label={`移除附件 ${item.name ?? attachmentNameForPath(item.path)}`}
                title="移除附件"
                onClick={() => removeAttachment(item.id)}
              >×</button>
            </span>
          )}</For>
        </div>
      </Show>
      <div class="input-row">
        <span class="cli-prefix">❯</span>
        <div class="input-editor-stack">
          <Show when={predictionController.prediction()}>{candidate => (
            <div class="input-ghost-suggestion" aria-hidden="true" data-prediction-source={candidate().source}>
              <span class="input-ghost-prefix">{draft()}</span><span>{candidate().text.slice(draft().length)}</span>
            </div>
          )}</Show>
          <textarea
            ref={textarea}
            class="input-textarea"
            aria-label="消息输入"
            aria-autocomplete="list"
            aria-controls={!emptyState() && palette.rows().length > 0 ? paletteId : undefined}
            aria-activedescendant={!emptyState() && palette.rows().length > 0 ? `${paletteId}-${palette.activeIndex()}` : undefined}
            value={draft()}
            onInput={event => {
              setDraft(event.currentTarget.value)
              predictionController.clearDismissed()
              palette.resetIndex()
              if (historyIndex() >= 0) setHistoryIndex(-1)
              resizeInput()
            }}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
            onCompositionStart={() => { composing = true }}
            onCompositionEnd={() => { composing = false }}
            placeholder={placeholder()}
            rows={1}
            disabled={isDisabled()}
          />
        </div>
        <button
          type="button"
          class="input-attach-btn"
          aria-label="添加附件"
          title="添加附件"
          disabled={isDisabled() || pickingAttachments()}
          aria-busy={pickingAttachments()}
          onClick={() => void attachFiles()}
        >
          <LucideIcon name="Paperclip" node={Paperclip} size={16} strokeWidth={1.7} />
        </button>
        <button type="button" class="input-submit-btn"
          disabled={isDisabled() || (submitAction() !== 'stop' && savingPaste()) || (!runtime().generating && !draft().trim())}
          aria-label={action().label}
          title={action().title}
          data-action={submitAction()}
          onClick={() => void (submitAction() === 'stop' ? cancel() : send())}>
          <Show when={action()} keyed>{current => (
            <LucideIcon name={current.icon} node={current.node} size={17} strokeWidth={2} />
          )}</Show>
        </button>
      </div>
    </div>
  )
}

function mergeAttachments(
  current: readonly WorkbenchAttachment[],
  incoming: readonly WorkbenchAttachment[],
): readonly WorkbenchAttachment[] {
  if (incoming.length === 0) return current
  const seen = new Set(current.map(item => item.id))
  const merged = [...current]
  for (const item of incoming) {
    if (seen.has(item.id)) continue
    seen.add(item.id)
    merged.push(item)
  }
  return merged.length === current.length ? current : merged
}

function sameAttachments(left: readonly WorkbenchAttachment[], right: readonly WorkbenchAttachment[]): boolean {
  return left.length === right.length && left.every((item, index) => item.id === right[index]?.id && item.path === right[index]?.path)
}
