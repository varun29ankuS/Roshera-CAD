import { TextArea, TextInput } from './ui';
import { todayUtc, type Errors, type JobForm } from '../lib/validation';

export const emptyJob: JobForm = { title: '', material: '', quantity: '1', neededBy: '', notes: '' };

export function jobPayload(f: JobForm): Record<string, unknown> {
  return {
    title: f.title.trim(),
    material: f.material.trim(),
    quantity: Number(f.quantity.trim()),
    neededBy: f.neededBy === '' ? null : f.neededBy,
    notes: f.notes.trim(),
  };
}

export function JobFields({ form, errors, onChange }: { form: JobForm; errors: Errors; onChange(f: JobForm): void }) {
  const set = (key: keyof JobForm) => (e: { target: { value: string } }) => onChange({ ...form, [key]: e.target.value });
  return (
    <>
      <TextInput label="Title" hint="What the part is, e.g. Motor bracket, rev B" value={form.title} onChange={set('title')} error={errors.title} maxLength={160} />
      <div className="row">
        <TextInput label="Material" hint="e.g. Aluminium 6061-T6" value={form.material} onChange={set('material')} error={errors.material} maxLength={120} />
        <TextInput label="Quantity" inputMode="numeric" value={form.quantity} onChange={set('quantity')} error={errors.quantity} />
        <TextInput label="Needed by (optional)" type="date" min={todayUtc()} value={form.neededBy} onChange={set('neededBy')} error={errors.neededBy} />
      </div>
      <TextArea
        label="Notes for the shops"
        hint="Finish, tolerances that matter, inspection, packing. Up to 5000 characters."
        rows={5}
        value={form.notes}
        onChange={set('notes')}
        error={errors.notes}
      />
    </>
  );
}
