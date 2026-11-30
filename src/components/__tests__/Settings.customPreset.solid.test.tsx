// @vitest-environment jsdom
/** @jsxImportSource solid-js */
// #515 改写点登记（迁移自 Settings.customPreset.test.tsx，React RTL → Solid）：
// - RTL 导入改 @solidjs/testing-library；补显式 afterEach(cleanup)（solid 不入 RTL 全局清理）。
// - AgentRuntimePanel 的 vi.mock 工厂改 Solid 空组件（#515 W1 起实体直连，mock 不产 React 元素）。
// - 点击后的 status/alert 断言包 vi.waitFor：solid 的 DOM 更新是微任务异步（原 React act
//   同步提交）；store 状态断言（同步写）保持同步。断言语义不变、集合不缩减。
import { cleanup, fireEvent, screen, within } from '@solidjs/testing-library'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { FakeInvoke } from '../../test/fakeInvoke'
import { mountSettingsSheet } from '../../test/settingsSheetHarness.solid'
import { useInterfaceModeStore } from '../../domains/interface/interfaceModeStore.ts'
import { useWorkspaceStore } from '../../domains/workspace/workspaceStore.ts'
import { useRuntimeStore } from '../../domains/runtime/runtimeStore.ts'
import { useIdentityStore } from '../../domains/identity/identityStore.ts'
import { useThemeStore } from '../../domains/theme/themeStore.ts'
import { useCustomPresetStore } from '../../domains/theme/customPresetStore.ts'
import { resetStores } from '../../test/resetStores.ts'

vi.mock('../settings/AgentRuntimePanel.solid.tsx', () => ({ default: () => null }))

const { invokeRef } = vi.hoisted(() => ({
  invokeRef: { current: null as null | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>) },
}))
vi.mock('@tauri-apps/api/core', async () => {
  const { tauriCoreMock } = await import('../../test-utils/tauriCoreMock')
  return tauriCoreMock((cmd, args) => invokeRef.current!(cmd, args))
})
/** 未注册命令 resolve undefined——预设状态断言不关心后台 invoke 返回值 */
class TolerantFakeInvoke extends FakeInvoke {
  override invoke(cmd: string, args?: unknown): Promise<unknown> {
    return super.invoke(cmd, args).catch((error: unknown) => {
      if (error instanceof Error && error.message.startsWith('Command not found')) return undefined
      throw error
    })
  }
}

const fakeInvoke = new TolerantFakeInvoke()
invokeRef.current = (cmd, args) => fakeInvoke.invoke(cmd, args)

describe('Settings custom preset controls', () => {
  beforeEach(() => {
    resetStores()
    useCustomPresetStore.setState({
      customPresets: [{
        id: 'custom-existing', name: '我的预设', theme: { chatFontSize: 13 }, createdAt: 1, updatedAt: 1,
      }],
    })
  })

  afterEach(async () => {
    cleanup()
  })

  it('区域组合分开应用消息样式与中控，允许另存为可恢复的整体快照', async () => {
    useInterfaceModeStore.getState().setInterfaceMode('modern-gui')
    mountSettingsSheet()
    fireEvent.click(screen.getByRole('button', { name: /按区域组装/ }))
    const style = screen.getByRole('combobox', { name: '组装·消息样式' })
    const cc = screen.getByRole('combobox', { name: '组装·中控台' })
    const before = useThemeStore.getState().chatFont
    fireEvent.change(style, { target: { value: 'factory:solarized:chat:style' } })
    fireEvent.change(cc, { target: { value: 'factory:glass:cc' } })
    expect(useThemeStore.getState().chatFont).toBe(before)
    fireEvent.click(screen.getByRole('button', { name: '应用组合' }))
    const theme = useThemeStore.getState()
    expect(theme.chatFont).toBe('mono')
    expect(theme.appliedPreset.chat).toBe('factory:solarized:chat:style')
    expect(theme.appliedPreset.cc).toBe('factory:glass:cc')
    fireEvent.input(screen.getByPlaceholderText('自定义预设名称'), { target: { value: '组合一' } })
    fireEvent.click(screen.getByRole('button', { name: '保存当前' }))
    await vi.waitFor(() => expect(screen.getByRole('button', { name: '组合一' })).toBeEnabled())
    useThemeStore.getState().setZoneField('chat', { chatFont: 'system' })
    fireEvent.click(screen.getByRole('button', { name: '组合一' }))
    await vi.waitFor(() => expect(useThemeStore.getState().chatFont).toBe('mono'))
  })

  it('中控预览与布局入口同处，进入编辑保留设置标签，目标缺席时可以查看预览', async () => {
    const { ctx, id } = mountSettingsSheet({ domain: 'appearance', section: 'cc' })
    const open = screen.getByRole('button', { name: '进入布局编辑器' })
    expect(open).toBeDisabled()
    const section = open.closest('.set-group') as HTMLElement
    expect(within(section).getByText(/示意图/)).toBeInTheDocument()
    expect(document.querySelector('.settings-preview-pane')).toBeNull()
    const workspace = useWorkspaceStore.getState()
    const target = workspace.openSheet({ kind: 'agent', title: 'A', agentId: 'peri' })!
    workspace.focusSheet(id)
    useIdentityStore.setState({ activeAgent: 'peri' })
    useRuntimeStore.getState().setAgentStatus('peri', { agent: 'peri', status: 'connected' })
    const ready = screen.getByRole('button', { name: '进入布局编辑器' })
    expect(ready).toBeEnabled()
    fireEvent.click(ready)
    await vi.waitFor(() => expect(ctx.focusSheet).toHaveBeenCalledWith(target))
    expect(useThemeStore.getState().ccEditMode).toBe(true)
    expect(ctx.closeSheet).not.toHaveBeenCalled()
  })

  it('shows an explicit success status when overwrite completes', async () => {
    mountSettingsSheet()
    const row = screen.getByText('我的预设').closest('.set-custom-preset') as HTMLElement
    fireEvent.click(within(row).getByRole('button', { name: '覆盖' }))

    await vi.waitFor(() => {
      expect(screen.getByRole('status')).toHaveTextContent('自定义预设已覆盖')
    })
    expect(useCustomPresetStore.getState().customPresets[0].updatedAt).toBeGreaterThan(1)
  })

  it('shows an explicit applied status when a custom preset chip is clicked', async () => {
    mountSettingsSheet()
    const row = screen.getByText('我的预设').closest('.set-custom-preset') as HTMLElement
    fireEvent.click(within(row).getByRole('button', { name: '我的预设' }))

    await expect(screen.findByRole('status')).resolves.toHaveTextContent('自定义预设已应用')
    expect(useThemeStore.getState().chatFontSize).toBe(13)
  })

  it('shows the failed provider when a custom preset transaction rolls back', async () => {
    useCustomPresetStore.setState({
      applyCustomPreset: vi.fn(async () => ({
        status: 'failed' as const, id: 'custom-existing', failedProvider: 'builtin.renderer-settings',
        message: '拒绝覆盖', rolledBack: true, revision: 2,
      })),
    } as never)
    mountSettingsSheet()
    const row = screen.getByText('我的预设').closest('.set-custom-preset') as HTMLElement
    fireEvent.click(within(row).getByRole('button', { name: '我的预设' }))

    await expect(screen.findByRole('alert')).resolves.toHaveTextContent('builtin.renderer-settings')
  })

  it('keeps a capture failure visible and reports it to the runtime error channel', async () => {
    const report = vi.spyOn(console, 'error').mockImplementation(() => {})
    useCustomPresetStore.setState({
      saveCustomPreset: () => { throw new Error('capture failed') },
    } as never)
    try {
      mountSettingsSheet()
      const row = screen.getByText('我的预设').closest('.set-custom-preset') as HTMLElement
      fireEvent.click(within(row).getByRole('button', { name: '覆盖' }))
      await vi.waitFor(() => {
        expect(screen.getByRole('alert')).toHaveTextContent('覆盖已有自定义预设失败：capture failed')
      })
      expect(report).toHaveBeenCalled()
    } finally {
      report.mockRestore()
    }
  })
})
