// The size of everything, so that a small window shows it all and a big one is filled.
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { getCurrentWindow } from '@tauri-apps/api/window'

const KEY = 'prosecco.textSize'

export const SIZES = [['auto', 'Auto'], ['bigger', 'Bigger'], ['biggest', 'Biggest']] as const
export type Size = (typeof SIZES)[number][0]
const MORE: Record<Size, number> = { auto: 0, bigger: 0.15, biggest: 0.3 }

/**
 * For a window of that many points. The screens are drawn for 1120 by 700.
 * Above that nearly all of the extra room goes to size: a maximised window shows
 * the same page, larger, and not a small one in a large frame.
 */
export function zoomFor(width: number, height: number, size: Size = 'auto'): number {
  const fit = Math.min(width / 1120, height / 700)
  if (!Number.isFinite(fit) || fit <= 0) return 1
  const zoom = fit < 1 ? Math.max(0.8, fit) : Math.min(3, 1 + (fit - 1) * 0.92)
  return Math.round((zoom + MORE[size]) * 20) / 20
}

let session: Size = 'auto'

export function textSize(): Size {
  try {
    const kept = localStorage.getItem(KEY)
    if (SIZES.some(([size]) => size === kept)) return kept as Size
  } catch {
    // No storage: it holds until the launcher closes.
  }
  return session
}

let applied = 0

export async function applyZoom(): Promise<void> {
  try {
    const at = getCurrentWindow()
    const [inner, factor] = await Promise.all([at.innerSize(), at.scaleFactor()])
    const zoom = zoomFor(inner.width / factor, inner.height / factor, textSize())
    if (zoom === applied) return
    applied = zoom
    await getCurrentWebview().setZoom(zoom)
  } catch {
    applied = 0
  }
}

export function setTextSize(size: Size): void {
  session = size
  try {
    localStorage.setItem(KEY, size)
  } catch {
    // As above.
  }
  void applyZoom()
}

export async function followWindow(): Promise<void> {
  await applyZoom()
  const at = getCurrentWindow()
  await Promise.all([at.onResized(() => void applyZoom()), at.onScaleChanged(() => void applyZoom())])
}
