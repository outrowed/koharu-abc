import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ThemeProvider } from 'next-themes'
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { SettingsPage } from '@/components/preferences/SettingsPage'
import { forkPreferenceDefaults, useForkPreferences } from '@/lib/forkPreferences'
import { queryClient } from '@/lib/queries'
import { useKoharuStore } from '@/lib/store'
import { commands, type Model, type Preferences } from '@koharu/ipc/protocol'

const models: Model[] = [
  { reference: 'acme/translator', name: 'Translator', vendor: 'acme', images: true, tools: false },
]

const preferences: Preferences = {
  pipeline: {
    detector: { model: 'koharu-layout-highres', onomatopoeia: true, style: false },
    recognizer: { model: 'hayai-ocr' },
    inpainter: { model: 'lama', prompt: 'Clean it' },
    translator: { model: 'acme/translator', target: 'en', vision: true },
    remote: null,
  },
  renderer: {},
  agent: {},
  providers: {},
}

function mockSettingsCommands() {
  vi.spyOn(commands, 'getPreferences').mockResolvedValue(preferences)
  vi.spyOn(commands, 'savePreferences').mockImplementation(async (next) => next)
  vi.spyOn(commands, 'listModels').mockResolvedValue(models)
  vi.spyOn(commands, 'listVendors').mockResolvedValue([{ name: 'openai', connected: false }])
  vi.spyOn(commands, 'listFonts').mockResolvedValue([])
  vi.spyOn(commands, 'getFontPreview').mockResolvedValue(new ArrayBuffer(0))
  vi.spyOn(commands, 'listSites').mockResolvedValue([])
  vi.spyOn(commands, 'getKeyboard').mockResolvedValue({})
  vi.spyOn(commands, 'getHardware').mockResolvedValue([])
  vi.spyOn(commands, 'hasServerToken').mockResolvedValue(false)
}

const i18nCapture: { instance?: ReturnType<typeof useTranslation>['i18n'] } = {}

function CaptureI18n() {
  const { i18n } = useTranslation()
  useEffect(() => {
    i18nCapture.instance = i18n
  }, [i18n])
  return null
}

function renderSettings() {
  const user = userEvent.setup()
  const view = testingRender(
    <QueryClientProvider client={queryClient}>
      <ThemeProvider attribute='class' defaultTheme='light' enableSystem={false}>
        <SettingsPage />
        <CaptureI18n />
      </ThemeProvider>
    </QueryClientProvider>,
  )
  return { user, view }
}

beforeEach(() => {
  useForkPreferences.setState({ preferences: { ...forkPreferenceDefaults } })
  localStorage.removeItem('theme')
  mockSettingsCommands()
})

describe('settings tabs', () => {
  it('renders every tab and switches through each tab sections', async () => {
    const { user } = renderSettings()

    const tabs = [
      ['Appearance', ['Appearance', 'Interface']],
      ['Canvas', ['Canvas', 'Background', 'Grid']],
      ['Keyboard', ['Keyboard', 'Edit', 'View', 'Text', 'Tools']],
      ['Hardware', ['Hardware', 'Graphics processors']],
      [
        'Pipeline',
        ['Pipeline', 'Detector', 'Recognizer', 'Inpainter', 'Translator', 'Processing server'],
      ],
      ['Providers', ['Providers', 'Connections']],
      ['Renderer', ['Renderer', 'Styles']],
      ['Gallery', ['Gallery', 'Accounts']],
    ] as const

    for (const [tab] of tabs) {
      expect(screen.getByRole('tab', { name: tab })).toBeInTheDocument()
    }
    expect(screen.getByRole('tab', { name: 'Appearance' })).toHaveAttribute('aria-selected', 'true')

    for (const [tab, headings] of tabs) {
      await user.click(screen.getByRole('tab', { name: tab }))
      for (const heading of headings) {
        expect(await screen.findByRole('heading', { name: heading })).toBeInTheDocument()
      }
    }
  })

  it('opens on the stored settings tab', async () => {
    useKoharuStore.setState({ settingsTab: 'canvas' })
    renderSettings()

    expect(await screen.findByRole('heading', { name: 'Canvas' })).toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'Canvas' })).toHaveAttribute('aria-selected', 'true')
  })

  it('drives appearance: theme, color theme, animations, and language', async () => {
    const { user } = renderSettings()

    const light = await screen.findByRole('button', { name: 'Light' })
    const dark = screen.getByRole('button', { name: 'Dark' })
    expect(light).toHaveAttribute('aria-pressed', 'true')
    expect(dark).toHaveAttribute('aria-pressed', 'false')

    await user.click(dark)
    await waitFor(() => expect(dark).toHaveAttribute('aria-pressed', 'true'))
    expect(document.documentElement).toHaveClass('dark')
    expect(localStorage.getItem('theme')).toBe('dark')

    await user.click(screen.getByRole('combobox', { name: 'Color theme' }))
    await user.click(await screen.findByRole('option', { name: 'Ocean' }))
    await waitFor(() => expect(useForkPreferences.getState().preferences.colorTheme).toBe('ocean'))
    expect(document.documentElement.dataset.palette).toBe('ocean')

    const animations = screen.getByRole('switch', { name: 'Interface animations' })
    expect(animations).toHaveAttribute('aria-checked', 'true')
    await user.click(animations)
    await waitFor(() =>
      expect(useForkPreferences.getState().preferences.interfaceAnimations).toBe(false),
    )
    expect(document.documentElement.dataset.motion).toBe('still')

    const changeLanguage = vi
      .spyOn(i18nCapture.instance!, 'changeLanguage')
      .mockResolvedValue(i18nCapture.instance as never)
    await user.click(screen.getByRole('combobox', { name: 'Language' }))
    await user.click(await screen.findByRole('option', { name: '日本語' }))
    expect(changeLanguage).toHaveBeenCalledWith('ja-JP')
  })

  it('drives canvas color, custom color, and grid spacing', async () => {
    const { user } = renderSettings()

    await user.click(screen.getByRole('tab', { name: 'Canvas' }))
    expect(await screen.findByRole('heading', { name: 'Canvas' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Custom color' })).not.toBeInTheDocument()

    await user.click(screen.getByRole('combobox', { name: 'Color' }))
    await user.click(await screen.findByRole('option', { name: 'Black' }))
    await waitFor(() => expect(useKoharuStore.getState().canvasColor).toBe('black'))

    await user.click(screen.getByRole('combobox', { name: 'Color' }))
    await user.click(await screen.findByRole('option', { name: 'Custom' }))
    await waitFor(() => expect(useKoharuStore.getState().canvasColor).toBe('custom'))
    await user.click(await screen.findByRole('button', { name: 'Custom color' }))
    fireEvent.change(await screen.findByRole('textbox', { name: 'Hex color code' }), {
      target: { value: '#123456' },
    })
    await waitFor(() => expect(useKoharuStore.getState().customCanvasColor).toBe('#123456'))

    const every = screen.getByLabelText('Gridline every (px)')
    expect(every).toHaveValue('100')
    fireEvent.change(every, { target: { value: '250' } })
    fireEvent.blur(every)
    expect(useKoharuStore.getState().grid.every).toBe(250)

    const subdivisions = screen.getByLabelText('Subdivisions')
    expect(subdivisions).toHaveValue('4')
    fireEvent.change(subdivisions, { target: { value: '8' } })
    fireEvent.blur(subdivisions)
    expect(useKoharuStore.getState().grid.subdivisions).toBe(8)
  })
})
