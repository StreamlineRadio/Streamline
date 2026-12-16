import { describe, expect, it } from 'vitest';
import { readLibrary, readScan } from './library-state';

describe('readLibrary', () => {
	it('is empty until the host has published the library', () => {
		expect(readLibrary(undefined)).toEqual({ folders: [], revision: 0 });
	});

	it('reads the folders and the revision', () => {
		expect(readLibrary({ folders: ['/music', '/jingles'], revision: 3 })).toEqual({
			folders: ['/music', '/jingles'],
			revision: 3
		});
	});

	it('leaves out what is no folder', () => {
		expect(readLibrary({ folders: ['/music', 1, null] }).folders).toEqual(['/music']);
	});
});

describe('readScan', () => {
	it('is null when no scan runs', () => {
		expect(readScan(undefined)).toBeNull();
		expect(readScan({ scanning: false, total: 2, scanned: 2 })).toBeNull();
	});

	it('has no total while the files are counted', () => {
		expect(readScan({ scanning: true, total: null, scanned: 0 })).toEqual({
			total: null,
			scanned: 0
		});
	});

	it('reads how far the scan is', () => {
		expect(readScan({ scanning: true, total: 10, scanned: 4 })).toEqual({ total: 10, scanned: 4 });
	});
});
