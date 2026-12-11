import { describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';
import FolderField from './FolderField.svelte';

const pickFolder = () => vi.fn().mockResolvedValue('/chosen/path');

describe('FolderField', () => {
	it('keeps the current value when the picker is canceled', async () => {
		const { getByText } = render(FolderField, {
			label: 'L',
			value: '/existing',
			pickFolder: vi.fn().mockResolvedValue(null)
		});
		await fireEvent.click(getByText('/existing'));
		await vi.waitFor(() => expect(getByText('/existing')).toBeTruthy());
	});

	it('renders label', () => {
		const { getByText } = render(FolderField, {
			label: 'Output folder',
			value: '',
			pickFolder: pickFolder()
		});
		expect(getByText('Output folder')).toBeTruthy();
	});

	it('shows placeholder when no value', () => {
		const { getByText } = render(FolderField, {
			label: 'L',
			value: '',
			placeholder: 'Pick a folder',
			pickFolder: pickFolder()
		});
		expect(getByText('Pick a folder')).toBeTruthy();
	});

	it('shows current value when set', () => {
		const { getByText } = render(FolderField, {
			label: 'L',
			value: '/my/folder',
			pickFolder: pickFolder()
		});
		expect(getByText('/my/folder')).toBeTruthy();
	});

	it('calls pickFolder on button click and shows the picked folder', async () => {
		const picker = pickFolder();
		const { getByRole, findByText } = render(FolderField, {
			label: 'L',
			value: '',
			pickFolder: picker
		});
		await fireEvent.click(getByRole('button'));
		expect(picker).toHaveBeenCalledOnce();
		expect(await findByText('/chosen/path')).toBeTruthy();
	});
});
