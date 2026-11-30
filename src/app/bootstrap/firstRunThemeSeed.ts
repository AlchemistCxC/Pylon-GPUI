/** 首启种子在插件注册之前执行，与界面模式切换共用已知终端模式的默认计划。 */
import { resolveLocalStorage, type PersistStringStorage } from '../../infrastructure/state/solidStoreKernel'
import { useInterfaceModeStore } from '../../domains/interface/interfaceModeStore.ts'
import { applyModeDefaultLanding } from '../../application/transactions/activateInterfaceMode.ts'

/** 主题域持久化键（themeStore attachSolidPersist 的 name）。 */
const THEME_PERSIST_KEY = 'pylon-theme'

/** 首启落定的界面模式（终端）。 */
export const FIRST_RUN_INTERFACE_MODE = 'terminal-like'

/**
 * 首启判定 + 种子动作。返回是否执行了种子（true = 首启）。
 *
 * 判定用 resolveLocalStorage()（不裸碰 localStorage，node 无存储环境返回 null
 * ⇒ 按「无存档」处理，与 persist 的空环境语义一致）。接线点 = `main.solid.tsx`
 * 的 `startupMark('main_module_eval')` 之后、`render(<KernelRoot/>)` 之前：
 * 主题域 persist 随模块求值同步 rehydrate（硬约束「rehydrate 完成之后」在此满足），
 * 此时挂载期写入尚未发生，可依据原始存档判断首启。
 */
export function applyFirstRunThemeSeed(
  storage: PersistStringStorage | null = resolveLocalStorage(),
): boolean {
  if (storage?.getItem(THEME_PERSIST_KEY) != null) return false
  applyModeDefaultLanding(FIRST_RUN_INTERFACE_MODE, 'interface-mode')
  useInterfaceModeStore.getState().setInterfaceMode(FIRST_RUN_INTERFACE_MODE)
  return true
}
