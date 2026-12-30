import { afterEach, expect, it, vi } from 'vitest';
import { scanBarcode } from './BarcodeCapture';

afterEach(() => vi.unstubAllGlobals());

it('本地识别保留前导零，多码不误填，并释放图像', async () => {
  const close = vi.fn();
  vi.stubGlobal('createImageBitmap', async () => ({close}));
  const codes = [{rawValue:'0036000291452'}];
  class Detector { async detect() { return codes; } }
  const file = new File([], 'test.jpg');
  expect(await scanBarcode(file, Detector)).toBe('0036000291452');
  codes.push({rawValue:'4006381333931'});
  await expect(scanBarcode(file, Detector)).rejects.toThrow();
  expect(close).toHaveBeenCalledTimes(2);
});
