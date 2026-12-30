import { useRef, useState } from 'react';
import { BARCODE_FORMATS, TEXT_FORMAT_LABELS, textValueIssue, type BarcodeFormat } from '@/shared/textFormat';

interface Detector {
  detect(image: ImageBitmap): Promise<{ rawValue: string }[]>;
}
type DetectorClass = new (options: { formats: string[] }) => Detector;

export async function scanBarcode(file: File, Detector: DetectorClass, format: BarcodeFormat = 'barcode') {
  if (file.size > 12 * 1024 * 1024) throw new Error('照片超过 12 MiB');
  const detector = new Detector({ formats: [BARCODE_FORMATS[format].detector] });
  const image = await createImageBitmap(file);
  try {
    const codes = await detector.detect(image);
    const valid = [...new Set(codes.map(c => c.rawValue).filter(v => v.trim() && !textValueIssue(format, v)))];
    if (valid.length !== 1) throw new Error('需要一个有效条码');
    return valid[0]!;
  } finally {
    image.close();
  }
}

/** 图片只在设备上处理。换记录或开始手输后丢弃未返回的结果。 */
export function BarcodeCapture({ format, onChange }: { format: BarcodeFormat; onChange: (v: string) => void }) {
  const input = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const Detector = (window as Window & { BarcodeDetector?: DetectorClass }).BarcodeDetector;
  if (!Detector || !window.createImageBitmap) return null;

  return <>
    <button type="button" disabled={busy} onClick={() => input.current?.click()}>
      {busy ? '识别中' : '扫码'}
    </button>
    <input ref={input} type="file" hidden accept="image/*" capture="environment" onChange={async e => {
      const source = e.currentTarget;
      const file = source.files?.[0];
      source.value = '';
      if (!file) return;
      setBusy(true);
      try {
        const barcode = await scanBarcode(file, Detector, format);
        if (input.current === source) onChange(barcode);
      } catch {
        if (input.current === source) window.alert('请拍摄一个清晰的 ' + TEXT_FORMAT_LABELS[format] + '，或手动输入');
      } finally { setBusy(false); }
    }}/>
  </>;
}
