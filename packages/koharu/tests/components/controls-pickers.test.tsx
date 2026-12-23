import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { KernelFaces } from '@/components/controls/KernelFaces'
import { ModelPicker } from '@/components/controls/ModelPicker'
import { OutputPicker } from '@/components/controls/OutputPicker'
import { queryClient } from '@/lib/queries'
import type { Face, FontFamily, Kernel, Model } from '@koharu/ipc/protocol'

// jsdom gives the virtualized list no scroll viewport, so render every row instead.
vi.mock('@tanstack/react-virtual', () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getTotalSize: () => count * 28,
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({
        key: index,
        index,
        start: index * 28,
      })),
    measureElement: vi.fn(),
    scrollToIndex: vi.fn(),
  }),
}))

function render(ui: ReactNode) {
  return testingRender(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>)
}

function model(
  vendor: string,
  id: string,
  name: string,
  extra: Partial<Model> = {},
): Model {
  return {
    reference: `${vendor}/${id}`,
    name,
    vendor,
    images: true,
    tools: true,
    ...extra,
  }
}

const models: Model[] = [
  model('acme', 'alpha', 'Acme Alpha'),
  model('beta', 'beta-one', 'Beta One'),
  model('acme', 'omega', 'Acme Omega'),
]

describe('ModelPicker', () => {
  it('groups models under their vendors, keeping each vendor in order of first appearance', async () => {
    render(<ModelPicker value={null} models={models} onSelect={vi.fn()} />)

    const options = await screen.findAllByRole('option')
    expect(options.map((option) => option.getAttribute('aria-label'))).toEqual([
      'Use Acme Alpha from acme',
      'Use Acme Omega from acme',
      'Use Beta One from beta',
    ])
    const headings = screen.getAllByRole('presentation')
    expect(
      headings.map((heading) => heading.textContent).filter((text) => text === 'acme' || text === 'beta'),
    ).toEqual(['acme', 'beta'])
  })

  it('selects a model when its row is clicked', async () => {
    const onSelect = vi.fn()
    const user = userEvent.setup()
    render(<ModelPicker value={null} models={models} onSelect={onSelect} />)

    await user.click(await screen.findByRole('option', { name: 'Use Beta One from beta' }))

    expect(onSelect).toHaveBeenCalledWith('beta/beta-one')
  })

  it('filters models by name, reference and vendor and shows an empty-result message', async () => {
    render(<ModelPicker value={null} models={models} onSelect={vi.fn()} />)
    const search = screen.getByRole('combobox', { name: 'Search models' })

    fireEvent.change(search, { target: { value: 'omega' } })
    await waitFor(() =>
      expect(screen.getAllByRole('option').map((option) => option.getAttribute('aria-label'))).toEqual([
        'Use Acme Omega from acme',
      ]),
    )

    fireEvent.change(search, { target: { value: 'beta-one' } })
    await waitFor(() =>
      expect(screen.getAllByRole('option').map((option) => option.getAttribute('aria-label'))).toEqual([
        'Use Beta One from beta',
      ]),
    )

    fireEvent.change(search, { target: { value: 'nothing matches' } })
    expect(await screen.findByText('No models match this search.')).toBeInTheDocument()
  })

  it('shows loading, empty and no-result messages from the loading and models state', async () => {
    const { rerender } = render(<ModelPicker value={null} models={[]} loading onSelect={vi.fn()} />)
    expect(screen.getByText(/Loading models/)).toBeInTheDocument()

    rerender(<ModelPicker value={null} models={[]} loading={false} onSelect={vi.fn()} />)
    expect(screen.getByText(/No models are available/)).toBeInTheDocument()

    rerender(<ModelPicker value={null} models={models} onSelect={vi.fn()} />)
    expect(
      await screen.findByRole('option', { name: 'Use Acme Alpha from acme' }),
    ).toBeInTheDocument()
  })

  it('marks the current model selected and renders a back heading when onBack is given', async () => {
    const onBack = vi.fn()
    const user = userEvent.setup()
    render(<ModelPicker value='beta/beta-one' models={models} onBack={onBack} onSelect={vi.fn()} />)

    expect(screen.getByText('Choose a model')).toBeInTheDocument()
    const selected = await screen.findByRole('option', { name: 'Use Beta One from beta' })
    expect(selected).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('option', { name: 'Use Acme Alpha from acme' })).toHaveAttribute(
      'aria-selected',
      'false',
    )

    await user.click(screen.getByRole('button', { name: 'Back' }))
    expect(onBack).toHaveBeenCalledTimes(1)
  })
})

describe('OutputPicker', () => {
  it('lists target languages, shows the current one and reports another choice', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(
      <OutputPicker targetLanguage='en' onBack={vi.fn()} onChange={onChange} />,
    )

    expect(screen.getByText('Translation output')).toBeInTheDocument()
    expect(screen.getByRole('listbox', { name: 'Target language' })).toBeInTheDocument()
    const english = await screen.findByRole('option', { name: 'English' })
    expect(english).toHaveAttribute('aria-selected', 'true')

    await user.click(screen.getByRole('option', { name: 'Japanese' }))
    expect(onChange).toHaveBeenCalledWith('ja')
  })

  it('does not report the current language again and filters with the search line', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(<OutputPicker targetLanguage='ja' onBack={vi.fn()} onChange={onChange} />)

    await user.click(screen.getByRole('option', { name: 'Japanese' }))
    expect(onChange).not.toHaveBeenCalled()

    const search = screen.getByRole('combobox', { name: 'Search languages' })
    fireEvent.change(search, { target: { value: 'german' } })
    await waitFor(() => {
      expect(screen.getAllByRole('option').map((option) => option.textContent)).toEqual(['German'])
    })

    fireEvent.change(search, { target: { value: 'no such language' } })
    expect(await screen.findByText('No languages match this search.')).toBeInTheDocument()
  })

  it('respects disabled and saving states and calls back from the heading', async () => {
    const onBack = vi.fn()
    const { rerender } = render(
      <OutputPicker targetLanguage='en' saving onBack={onBack} onChange={vi.fn()} />,
    )
    expect(screen.getByRole('button', { name: 'Back' })).toBeDisabled()
    expect(screen.getByRole('combobox', { name: 'Search languages' })).toHaveAttribute(
      'readonly',
    )

    rerender(
      <OutputPicker targetLanguage='en' disabled onBack={onBack} onChange={vi.fn()} />,
    )
    expect(screen.getByRole('button', { name: 'Back' })).toBeEnabled()
    expect(screen.getByRole('combobox', { name: 'Search languages' })).toHaveAttribute(
      'readonly',
    )
  })
})

describe('KernelFaces', () => {
  const families: FontFamily[] = [
    {
      name: 'Inter',
      faces: [
        { post_script_name: 'Inter-Regular', weight: 400, weight_range: null, italic: false },
        { post_script_name: 'Inter-Bold', weight: 700, weight_range: null, italic: false },
      ],
    },
  ]

  const faces = {
    antique: { Latn: { family: 'Inter' } },
    gothic: { Latn: { family: 'Inter', italic: true } },
    mincho: { Latn: { weight: 700 } },
  } as const satisfies Record<string, Record<string, Face>>

  it('renders a row for every kernel with font, weight and italic controls', () => {
    render(
      <QueryClientProvider client={queryClient}>
        <KernelFaces
          script='Latn'
          faces={faces}
          families={families}
          onChange={vi.fn()}
        />
      </QueryClientProvider>,
    )

    expect(screen.getByText('Antique')).toBeInTheDocument()
    expect(screen.getByText('Gothic')).toBeInTheDocument()
    expect(screen.getByLabelText('Gothic font')).toBeInTheDocument()
    expect(screen.getByLabelText('Gothic weight')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Gothic italic' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )
    expect(screen.getByRole('button', { name: 'Antique italic' })).toHaveAttribute(
      'aria-pressed',
      'false',
    )
    expect(screen.getByText('Mincho styles')).toBeInTheDocument()
    expect(screen.getByText('Brush styles')).toBeInTheDocument()
  })

  it('merges an italic toggle into the current face and clears a face whose values are all gone', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    render(
      <QueryClientProvider client={queryClient}>
        <KernelFaces
          script='Latn'
          faces={faces}
          families={families}
          onChange={onChange}
        />
      </QueryClientProvider>,
    )

    await user.click(screen.getByRole('button', { name: 'Antique italic' }))
    expect(onChange).toHaveBeenLastCalledWith('antique', { family: 'Inter', italic: true })

    await user.click(screen.getByRole('button', { name: 'Gothic italic' }))
    expect(onChange).toHaveBeenLastCalledWith('gothic', { family: 'Inter', italic: null })
  })

  it('emits null when the last set value is removed and maps a weight choice back to a number', async () => {
    const onChange = vi.fn()
    const user = userEvent.setup()
    const onlyItalic: Partial<Record<Kernel, Record<string, Face>>> = {
      design: { Latn: { italic: true } },
    }
    const { rerender } = render(
      <QueryClientProvider client={queryClient}>
        <KernelFaces
          script='Latn'
          faces={onlyItalic}
          families={families}
          onChange={onChange}
        />
      </QueryClientProvider>,
    )

    await user.click(screen.getByRole('button', { name: 'Design italic' }))
    expect(onChange).toHaveBeenLastCalledWith('design', null)

    await user.click(screen.getByRole('combobox', { name: 'Gothic weight' }))
    await user.click(await screen.findByRole('option', { name: '700' }))
    expect(onChange).toHaveBeenLastCalledWith('gothic', { weight: 700 })

    rerender(
      <QueryClientProvider client={queryClient}>
        <KernelFaces
          script='Latn'
          faces={{ gothic: { Latn: { family: 'Inter', weight: 700 } } }}
          families={families}
          onChange={onChange}
        />
      </QueryClientProvider>,
    )
    await user.click(screen.getByRole('combobox', { name: 'Gothic weight' }))
    await user.click(await screen.findByRole('option', { name: 'Default' }))
    expect(onChange).toHaveBeenLastCalledWith('gothic', { family: 'Inter', weight: null })
  })

  it('offers the weights of the font and includes an out-of-family weight already set', async () => {
    const user = userEvent.setup()
    render(
      <QueryClientProvider client={queryClient}>
        <KernelFaces
          script='Latn'
          faces={{ gothic: { Latn: { family: 'Inter', weight: 900 } } }}
          families={families}
          onChange={vi.fn()}
        />
      </QueryClientProvider>,
    )

    await user.click(screen.getByRole('combobox', { name: 'Gothic weight' }))
    expect((await screen.findAllByRole('option')).map((option) => option.textContent)).toEqual([
      'Default',
      '400',
      '700',
      '900',
    ])
  })
})
