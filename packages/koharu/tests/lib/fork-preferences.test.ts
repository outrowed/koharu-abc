import { afterEach, describe, expect, it, vi } from 'vitest'

import {
  FORK_PREFERENCES_STORAGE_KEY,
  colorThemes,
  forkPreferenceDefaults,
  useForkPreferences,
} from '@/lib/forkPreferences'

// forkPreferences applies itself to <html> on module load and on every change,
// reads localStorage once at load, and merges writes over whatever is stored.
// Each test re-imports the module fresh so load-time behaviour is exercised.

type Stored = { colorTheme?: unknown; interfaceAnimations?: unknown }

async function load(stored: Stored | 'corrupt' | null) {
  vi.resetModules()
  if (stored === null) {
    localStorage.removeItem(FORK_PREFERENCES_STORAGE_KEY)
  } else if (stored === 'corrupt') {
    localStorage.setItem(FORK_PREFERENCES_STORAGE_KEY, '{not json')
  } else {
    localStorage.setItem(FORK_PREFERENCES_STORAGE_KEY, JSON.stringify(stored))
  }
  document.documentElement.removeAttribute('data-palette')
  document.documentElement.removeAttribute('data-motion')
  return import('@/lib/forkPreferences')
}

afterEach(() => {
  localStorage.removeItem(FORK_PREFERENCES_STORAGE_KEY)
  vi.resetModules()
})

describe('fork preferences', () => {
  it('falls back to the defaults when nothing is stored', async () => {
    const mod = await load(null)
    expect(mod.useForkPreferences.getState().preferences).toEqual(forkPreferenceDefaults)
    expect(document.documentElement.dataset.palette).toBe('koharu')
    expect(document.documentElement.dataset.motion).toBe('full')
  })

  it('restores a stored theme and motion setting', async () => {
    const mod = await load({ colorTheme: 'ocean', interfaceAnimations: false })
    expect(mod.useForkPreferences.getState().preferences).toEqual({
      colorTheme: 'ocean',
      interfaceAnimations: false,
    })
    expect(document.documentElement.dataset.palette).toBe('ocean')
    expect(document.documentElement.dataset.motion).toBe('still')
  })

  it('rejects unknown themes and treats anything but false as animations on', async () => {
    const mod = await load({ colorTheme: 'no-such-theme', interfaceAnimations: 'yes' })
    expect(mod.useForkPreferences.getState().preferences).toEqual(forkPreferenceDefaults)
    // The stored object is not theirs to rewrite; loading never persists.
    expect(localStorage.getItem(FORK_PREFERENCES_STORAGE_KEY)).toContain('no-such-theme')
  })

  it('falls back to the defaults on corrupt storage', async () => {
    const mod = await load('corrupt')
    expect(mod.useForkPreferences.getState().preferences).toEqual(forkPreferenceDefaults)
  })

  it('persists a change merged over the stored object', async () => {
    const mod = await load({ colorTheme: 'ocean', interfaceAnimations: false })
    mod.useForkPreferences.getState().setPreference('colorTheme', 'matcha')

    expect(mod.useForkPreferences.getState().preferences).toEqual({
      colorTheme: 'matcha',
      interfaceAnimations: false,
    })
    expect(JSON.parse(localStorage.getItem(FORK_PREFERENCES_STORAGE_KEY) ?? 'null')).toEqual({
      colorTheme: 'matcha',
      interfaceAnimations: false,
    })
    expect(document.documentElement.dataset.palette).toBe('matcha')
  })

  it('rewrites corrupt storage with just the new preferences on a change', async () => {
    const mod = await load('corrupt')
    mod.useForkPreferences.getState().setPreference('interfaceAnimations', false)

    expect(JSON.parse(localStorage.getItem(FORK_PREFERENCES_STORAGE_KEY) ?? 'null')).toEqual({
      colorTheme: 'koharu',
      interfaceAnimations: false,
    })
  })

  it('only offers the palettes the themes stylesheet names', () => {
    expect([...colorThemes]).toEqual(['koharu', 'aniswipe', 'ocean', 'matcha'])
    expect(useForkPreferences.getState().preferences.colorTheme).toBeTypeOf('string')
  })
})
