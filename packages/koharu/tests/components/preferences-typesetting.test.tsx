import { QueryClientProvider } from '@tanstack/react-query'
import { render as testingRender, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { TypesettingPreferences } from '@/components/preferences/TypesettingPreferences'
import { queryClient } from '@/lib/queries'
import { commands, type FontFamily, type RendererConfig } from '@koharu/ipc/protocol'

const families: FontFamily[] = [
  {
    name: 'Alpha',
    faces: [{ post_script_name: 'Alpha-Regular', weight: 400, weight_range: null, italic: false }],
  },
  { name: 'Beta', faces: [] },
]

async function renderTypesetting(value: RendererConfig = {}, onChange = vi.fn()) {
  const user = userEvent.setup()
  vi.spyOn(commands, 'listFonts').mockResolvedValue(families)
  vi.spyOn(commands, 'getFontPreview').mockResolvedValue(new ArrayBuffer(0))
  testingRender(
    <QueryClientProvider client={queryClient}>
      <TypesettingPreferences value={value} onChange={onChange} />
    </QueryClientProvider>,
  )
  await waitFor(() => expect(screen.getByRole('combobox', { name: 'Mincho font' })).toBeEnabled())
  return { user, onChange }
}

describe('typesetting preferences', () => {
  it('renders the script selector, kernel faces, and restore defaults', async () => {
    await renderTypesetting()

    expect(screen.getByRole('heading', { name: 'Renderer' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Styles' })).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: 'Script' })).toHaveTextContent('Latin')
    expect(screen.getByRole('combobox', { name: 'Mincho font' })).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: 'Mincho weight' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Mincho italic' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Mincho styles' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Brush styles' })).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Design styles' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Restore defaults' })).toBeInTheDocument()
  })

  it('routes face changes to the chosen script and merges them with existing styles', async () => {
    const value: RendererConfig = {
      styles: {
        mincho: { Latn: { family: 'Alpha', weight: 700 }, Jpan: { family: 'Beta' } },
        gothic: { Latn: { family: 'Beta' } },
      },
    }
    const { user, onChange } = await renderTypesetting(value)

    await user.click(screen.getByRole('combobox', { name: 'Script' }))
    await user.click(await screen.findByRole('option', { name: 'Japanese' }))
    expect(screen.getByRole('combobox', { name: 'Script' })).toHaveTextContent('Japanese')

    await user.click(screen.getByRole('combobox', { name: 'Mincho font' }))
    await user.click(await screen.findByRole('option', { name: 'Alpha' }))

    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1))
    expect(onChange).toHaveBeenLastCalledWith({
      styles: {
        mincho: {
          Latn: { family: 'Alpha', weight: 700 },
          Jpan: { family: 'Alpha' },
        },
        gothic: { Latn: { family: 'Beta' } },
      },
    })
  })

  it('merges an italic flag into an existing face', async () => {
    const value: RendererConfig = {
      styles: { mincho: { Latn: { family: 'Alpha', weight: 700 } } },
    }
    const { user, onChange } = await renderTypesetting(value)

    await user.click(screen.getByRole('button', { name: 'Mincho italic' }))

    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1))
    expect(onChange).toHaveBeenLastCalledWith({
      styles: { mincho: { Latn: { family: 'Alpha', weight: 700, italic: true } } },
    })
  })

  it('merges a weight selection into an existing face', async () => {
    const value: RendererConfig = {
      styles: { mincho: { Latn: { family: 'Alpha' } } },
    }
    const { user, onChange } = await renderTypesetting(value)

    await user.click(screen.getByRole('combobox', { name: 'Mincho weight' }))
    await user.click(await screen.findByRole('option', { name: '700' }))

    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1))
    expect(onChange).toHaveBeenLastCalledWith({
      styles: { mincho: { Latn: { family: 'Alpha', weight: 700 } } },
    })
  })

  it('asks before restoring the default styles', async () => {
    const value: RendererConfig = {
      styles: { gothic: { Latn: { family: 'Alpha' } } },
    }
    const { user, onChange } = await renderTypesetting(value)

    await user.click(screen.getByRole('button', { name: 'Restore defaults' }))
    const dialog = await screen.findByRole('alertdialog')
    expect(within(dialog).getByText('Restore the default styles?')).toBeInTheDocument()
    expect(
      within(dialog).getByText(
        "Every script's styles go back to Koharu's own. The fonts you set here are lost; projects keep their own styles.",
      ),
    ).toBeInTheDocument()

    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(onChange).not.toHaveBeenCalled()

    await user.click(screen.getByRole('button', { name: 'Restore defaults' }))
    const confirmation = await screen.findByRole('alertdialog')
    await user.click(within(confirmation).getByRole('button', { name: 'Restore defaults' }))

    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1))
    expect(onChange.mock.calls[0][0].styles).toBeUndefined()
  })
})
