import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { ExportDialog, previewPattern } from '@/components/app/ExportDialog'
import type { ExportOptions } from '@koharu/ipc/protocol'

function renderDialog({
  pages = ['p1', 'p2'],
  selected = ['p2'],
}: {
  pages?: string[]
  selected?: string[]
} = {}) {
  const onStart = vi.fn<(pages: string[], options: ExportOptions) => void>()
  const onOpenChange = vi.fn<(open: boolean) => void>()
  render(
    <ExportDialog
      open
      onOpenChange={onOpenChange}
      pages={pages}
      selected={selected}
      onStart={onStart}
    />,
  )
  return { onStart, onOpenChange }
}

function previewText(): string {
  return screen.getByText(/\.[a-z]+$/, { selector: 'p' }).textContent ?? ''
}

describe('previewPattern parity with the Rust naming template', () => {
  it('renders the default pattern with a four-digit index and the page label', () => {
    expect(previewPattern('{index:04}_{label}')).toEqual({ name: '0001_page-01' })
    expect(previewPattern('{index:04}_{label}')).not.toEqual({ name: '0042_page-42' })
  })

  it('leaves an index without a width unpadded and pads a width with zeroes', () => {
    expect(previewPattern('{index}')).toEqual({ name: '1' })
    expect(previewPattern('{index:2}')).toEqual({ name: '01' })
    expect(previewPattern('{index:1}')).toEqual({ name: '1' })
  })

  it('accepts a label token and literal separators text', () => {
    expect(previewPattern('{label}')).toEqual({ name: 'page-01' })
    expect(previewPattern('cover-{index:03}-{label}')).toEqual({
      name: 'cover-001-page-01',
    })
  })

  it('rejects unknown tokens, unclosed braces and bad widths', () => {
    expect(previewPattern('{page}')).toEqual({ error: 'token' })
    expect(previewPattern('{index')).toEqual({ error: 'unclosed' })
    expect(previewPattern('{label}}')).toEqual({ error: 'unclosed' })
    expect(previewPattern('{index:wide}')).toEqual({ error: 'width' })
    expect(previewPattern('{index:33}')).toEqual({ error: 'width' })
  })

  it('rejects path separators, forbidden characters and parent-directory names', () => {
    expect(previewPattern('out/{label}')).toEqual({ error: 'separator' })
    expect(previewPattern('out\\{label}')).toEqual({ error: 'separator' })
    expect(previewPattern('..{label}')).toEqual({ error: 'separator' })
    expect(previewPattern('{label}:x')).toEqual({ error: 'separator' })
  })

  it('falls back to page for an empty or blank result and trims edges', () => {
    expect(previewPattern('')).toEqual({ name: 'page' })
    expect(previewPattern('   ')).toEqual({ name: 'page' })
    expect(previewPattern('  {index}  ')).toEqual({ name: '1' })
  })

  it('leaves collisions to the server render, as the preview shows one page at a time', () => {
    // The client previews one page's name; the Rust `Names::unique` adds `_2` when two pages
    // render the same stem. The preview must remain deterministic rather than inventing one.
    expect(previewPattern('{label}')).toEqual({ name: 'page-01' })
    expect(previewPattern('{label}')).toEqual({ name: 'page-01' })
  })
})

describe('ExportDialog', () => {
  it('starts with the selected scope, images in PNG, and the default pattern', async () => {
    const user = userEvent.setup()
    const { onStart, onOpenChange } = renderDialog()

    expect(screen.getByRole('radio', { name: 'Selected (1)' })).toBeChecked()
    expect(screen.getByRole('radio', { name: 'All pages (2)' })).not.toBeChecked()
    expect(screen.getByRole('checkbox', { name: 'Images' })).toBeChecked()
    expect(screen.getByRole('combobox', { name: 'Image format' })).toHaveTextContent('PNG')
    expect(screen.getByLabelText('Filename pattern')).toHaveValue('{index:04}_{label}')
    expect(previewText()).toBe('0001_page-01.png')

    await user.click(screen.getByRole('button', { name: 'Export' }))

    expect(onStart).toHaveBeenCalledWith(['p2'], {
      formats: ['images'],
      image: 'png',
      pattern: '{index:04}_{label}',
      subfolders: false,
    })
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('defaults to all pages and disables selected scope when nothing is selected', () => {
    renderDialog({ selected: [] })

    expect(screen.getByRole('radio', { name: 'All pages (2)' })).toBeChecked()
    expect(screen.getByRole('radio', { name: 'Selected (0)' })).toHaveAttribute(
      'aria-disabled',
      'true',
    )
    expect(screen.queryByRole('radio', { name: 'Selected (0)' })).not.toBeChecked()
  })

  it('builds formats, quality, extension and subfolders from the controls', async () => {
    const user = userEvent.setup()
    const { onStart } = renderDialog()

    await user.click(screen.getByRole('checkbox', { name: 'PSD' }))
    const subfolders = screen.getByRole('checkbox', { name: 'Separate folders per format' })
    expect(subfolders).toBeEnabled()
    await user.click(subfolders)

    await user.click(screen.getByRole('combobox', { name: 'Image format' }))
    await user.click(await screen.findByRole('option', { name: 'JPEG' }))
    expect(previewText()).toBe('0001_page-01.jpg')

    const quality = screen
      .getByRole('group', { name: 'Quality' })
      .querySelector<HTMLInputElement>('input[type="range"]')!
    expect(quality).toBeInTheDocument()
    fireEvent.change(quality, { target: { value: '100' } })

    await waitFor(() => expect(quality).toHaveValue('100'))
    expect(screen.getByText('100')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Export' }))

    const [pages, options] = onStart.mock.calls[0] as [string[], ExportOptions]
    expect(pages).toEqual(['p2'])
    expect(options.formats).toEqual(['images', 'psd'])
    expect(options.subfolders).toBe(true)
    expect(options.image).toEqual({ jpeg: { quality: 100 } })
  })

  it('uses the image extension for archives and PSD when no page images are chosen', async () => {
    const user = userEvent.setup()
    const { onStart } = renderDialog()

    await user.click(screen.getByRole('checkbox', { name: 'Images' }))
    await user.click(screen.getByRole('checkbox', { name: 'CBZ' }))
    expect(previewText()).toBe('0001_page-01.png')

    await user.click(screen.getByRole('checkbox', { name: 'PSD' }))
    await user.click(screen.getByRole('checkbox', { name: 'CBZ' }))
    expect(previewText()).toBe('0001_page-01.psd')
    expect(screen.getByRole('checkbox', { name: 'Separate folders per format' })).toHaveAttribute(
      'aria-disabled',
      'true',
    )

    await user.click(screen.getByRole('button', { name: 'Export' }))
    expect(onStart.mock.calls[0]![1].formats).toEqual(['psd'])
    expect(onStart.mock.calls[0]![1].subfolders).toBe(false)
  })

  it('only keeps subfolders while both images and PSD are chosen', async () => {
    const user = userEvent.setup()
    renderDialog()

    await user.click(screen.getByRole('checkbox', { name: 'PSD' }))
    const subfolders = screen.getByRole('checkbox', { name: 'Separate folders per format' })
    expect(subfolders).toBeEnabled()
    await user.click(subfolders)
    expect(subfolders).toBeChecked()

    await user.click(screen.getByRole('checkbox', { name: 'Images' }))
    expect(subfolders).toHaveAttribute('aria-disabled', 'true')
    expect(subfolders).not.toBeChecked()
  })

  it('shows the pattern error while typing and disables Export until valid', async () => {
    const user = userEvent.setup()
    const { onStart } = renderDialog()
    const pattern = screen.getByLabelText('Filename pattern')

    fireEvent.change(pattern, { target: { value: '{page}' } })

    expect(screen.getByRole('alert')).toHaveTextContent('Unknown token')
    expect(pattern).toHaveAttribute('aria-invalid', 'true')
    expect(screen.getByRole('button', { name: 'Export' })).toBeDisabled()

    fireEvent.change(pattern, { target: { value: '' } })
    expect(previewText()).toBe('page.png')
    expect(screen.getByRole('button', { name: 'Export' })).toBeEnabled()

    await user.click(screen.getByRole('button', { name: 'Export' }))
    expect(onStart.mock.calls[0]![1].pattern).toBe('')
  })

  it('disables Export with no formats and lets Cancel close without starting', async () => {
    const user = userEvent.setup()
    const { onStart, onOpenChange } = renderDialog()

    await user.click(screen.getByRole('checkbox', { name: 'Images' }))
    expect(screen.getByRole('button', { name: 'Export' })).toBeDisabled()

    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(onStart).not.toHaveBeenCalled()
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('keeps the quality control and format choice disabled while neither images nor CBZ is chosen', async () => {
    const user = userEvent.setup()
    renderDialog()

    await user.click(screen.getByRole('checkbox', { name: 'Images' }))
    expect(screen.getByRole('checkbox', { name: 'Images' })).not.toBeChecked()
    expect(screen.getByRole('combobox', { name: 'Image format' })).toBeDisabled()

    await user.click(screen.getByRole('checkbox', { name: 'CBZ' }))
    expect(screen.getByRole('combobox', { name: 'Image format' })).toBeEnabled()
  })

  it('reflects external open changes through the controlled dialog', async () => {
    function Harness() {
      const [open, setOpen] = useState(true)
      return (
        <>
          <button type='button' onClick={() => setOpen(true)}>
            Reopen
          </button>
          <ExportDialog
            open={open}
            onOpenChange={setOpen}
            pages={['p1']}
            selected={[]}
            onStart={() => undefined}
          />
        </>
      )
    }

    const user = userEvent.setup()
    render(<Harness />)
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

    await user.click(screen.getByRole('button', { name: 'Reopen' }))
    expect(await screen.findByRole('dialog')).toBeInTheDocument()
  })
})

