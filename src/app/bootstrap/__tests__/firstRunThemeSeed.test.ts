// @vitest-environment jsdom
/**
 * CC-14 首启主题种子：判定 / 动作 / 幂等三条面。
 *
 * 判定与动作直接驱动真实 themeStore / interfaceModeStore 单例（与种子生产路径
 * 同构）；存储用 jsdom localStorage 真身（persist writeBack 真落盘，可断言
 * pylon-theme 信封）。
 */
import { beforeEach, describe, expect, it } from 'vitest'
import { applyFirstRunThemeSeed } from '../firstRunThemeSeed.ts'
import { useThemeStore } from '../../../domains/theme/themeStore.ts'
import { useInterfaceModeStore } from '../../../domains/interface/interfaceModeStore.ts'
import { planModeDefaultForInterfaceMode } from '../../../domains/theme/zones/modeLandingPlan.ts'
import { usePresentationPreferenceStore } from '../../../domains/presentation/presentationPreferenceStore.ts'
import { THEME_SCHEMA_VERSION } from '../../../domains/theme/migration.ts'

/**
 * 恢复两个 store 的内存初始态。**必须先恢复再清 localStorage**：setState 会触发
 * persist writeBack 落盘，顺序颠倒会让「空存储」前提被 restore 自己写脏。
 */
function restoreStores(): void {
  usePresentationPreferenceStore.setState(usePresentationPreferenceStore.getInitialState(), true)
  useThemeStore.setState(useThemeStore.getInitialState(), true)
  useInterfaceModeStore.setState(useInterfaceModeStore.getInitialState(), true)
}

beforeEach(() => {
  restoreStores()
  localStorage.clear()
})

describe('applyFirstRunThemeSeed', () => {
  it('空存储 ⇒ 首启：返回 true，界面模式落 terminal-like', () => {
    expect(applyFirstRunThemeSeed()).toBe(true)
    expect(useInterfaceModeStore.getState().interfaceMode).toBe('terminal-like')
  })

  it('首启应用终端隐藏默认单的全量值、结构与样式身份，写入主题存档', () => {
    usePresentationPreferenceStore.getState().setActiveProfileId('stale.profile')
    expect(applyFirstRunThemeSeed()).toBe(true)
    const plan = planModeDefaultForInterfaceMode('terminal-like')!
    expect(useThemeStore.getState()).toMatchObject(plan.theme)
    expect(usePresentationPreferenceStore.getState().activeProfileId).toBe('builtin.presentation.terminal-classic')
    const envelope = JSON.parse(localStorage.getItem('pylon-theme') ?? 'null') as {
      state: Record<string, unknown>
      version: number
    } | null
    expect(envelope).not.toBeNull()
    expect(envelope?.version).toBe(THEME_SCHEMA_VERSION)
    expect(envelope?.state.accent).toBe(plan.theme.accent)
    expect(envelope?.state.msgStyle).toBe(plan.theme.msgStyle)
    expect(applyFirstRunThemeSeed()).toBe(false)
  })

  it('已有 pylon-theme ⇒ no-op：返回 false，两 store 状态零变化', () => {
    localStorage.setItem(
      'pylon-theme',
      JSON.stringify({ state: {}, version: THEME_SCHEMA_VERSION }),
    )
    const themeBefore = useThemeStore.getState()
    const modeBefore = useInterfaceModeStore.getState()
    const presentationBefore = usePresentationPreferenceStore.getState()
    expect(applyFirstRunThemeSeed()).toBe(false)
    expect(useThemeStore.getState()).toBe(themeBefore)
    expect(useInterfaceModeStore.getState()).toBe(modeBefore)
    expect(usePresentationPreferenceStore.getState()).toBe(presentationBefore)
  })
})
