import { QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render as testingRender, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { NumberField, TextField } from '@/components/preferences/PreferenceFields'
import { queryClient } from '@/lib/queries'

function render(ui: React.ReactNode) {
  return testingRender(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>)
}

function NumberHarness({
  initial,
  onChange,
  min,
  max,
  step,
  integer,
}: {
  initial: number | null
  onChange?: (value: number | null) => void
  min?: number
  max?: number
  step?: number
  integer?: boolean
}) {
  const [value, setValue] = useState<number | null>(initial)
  return (
    <>
      <NumberField
        label='Count'
        value={value}
        min={min}
        max={max}
        step={step}
        integer={integer}
        onChange={(next) => {
          setValue(next)
          onChange?.(next)
        }}
      />
      <output data-testid='value'>{String(value)}</output>
    </>
  )
}

describe('preference fields', () => {
  it('clamps NumberField input to min and max while typing', async () => {
    const user = userEvent.setup()
    const onChange = vi.fn()
    render(<NumberHarness initial={5} min={1} max={10} step={1} integer onChange={onChange} />)

    const input = screen.getByLabelText('Count')
    expect(input).toHaveValue('5')

    await user.clear(input)
    await user.type(input, '99')
    await user.tab()
    expect(input).toHaveValue('10')
    expect(screen.getByTestId('value')).toHaveTextContent('10')
    expect(onChange).toHaveBeenLastCalledWith(10)

    await user.clear(input)
    await user.type(input, '0')
    await user.tab()
    expect(input).toHaveValue('1')
    expect(screen.getByTestId('value')).toHaveTextContent('1')
    expect(onChange).toHaveBeenLastCalledWith(1)
  })

  it('rounds to a whole number when integer is set', async () => {
    const user = userEvent.setup()
    const onChange = vi.fn()
    render(<NumberHarness initial={5} min={0} max={10} step={1} integer onChange={onChange} />)

    const input = screen.getByLabelText('Count')
    await user.clear(input)
    await user.type(input, '3.7')
    await user.tab()

    expect(screen.getByTestId('value')).toHaveTextContent('4')
    expect(input).toHaveValue('4')
    expect(onChange).toHaveBeenLastCalledWith(4)
  })

  it('clears NumberField to null and ignores non-numeric text', async () => {
    const user = userEvent.setup()
    const onChange = vi.fn()
    render(<NumberHarness initial={5} min={1} max={10} onChange={onChange} />)

    const input = screen.getByLabelText('Count')
    await user.clear(input)
    await user.tab()

    expect(screen.getByTestId('value')).toHaveTextContent('null')
    expect(input).toHaveValue('')
    await waitFor(() => expect(onChange).toHaveBeenLastCalledWith(null))

    fireEvent.change(input, { target: { value: 'abc' } })
    expect(screen.getByTestId('value')).toHaveTextContent('null')
  })

  it('reverts the visible draft to the controlled value on blur when the parent ignores it', async () => {
    const onChange = vi.fn()
    render(<NumberField label='Count' value={5} min={1} max={10} step={1} onChange={onChange} />)

    const input = screen.getByLabelText('Count')
    fireEvent.change(input, { target: { value: '99' } })
    fireEvent.blur(input)

    expect(onChange).toHaveBeenLastCalledWith(10, expect.anything())
    expect(input).toHaveValue('5')
  })

  it('shows the placeholder when NumberField is null', () => {
    render(<NumberField label='Count' value={null} placeholder='Default' onChange={vi.fn()} />)

    const input = screen.getByLabelText('Count')
    expect(input).toHaveValue('')
    expect(input).toHaveAttribute('placeholder', 'Default')
  })

  it('renders TextField with its label, type, and value and reports changes', () => {
    const onChange = vi.fn()
    render(
      <TextField label='Address' value='https://example.test' type='url' onChange={onChange} />,
    )

    const input = screen.getByLabelText('Address')
    expect(input).toHaveAttribute('type', 'url')
    expect(input).toHaveValue('https://example.test')

    fireEvent.change(input, { target: { value: 'https://koharu.example' } })
    expect(onChange).toHaveBeenCalledWith('https://koharu.example')
  })

  it('defaults TextField to a plain text input', () => {
    render(<TextField label='Name' value='Koharu' onChange={vi.fn()} />)

    expect(screen.getByLabelText('Name')).toHaveAttribute('type', 'text')
  })
})
