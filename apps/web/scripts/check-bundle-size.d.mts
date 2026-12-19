export interface BundleBudgets {
  entryJsGzipKb: number;
  entryCssGzipKb: number;
  vendorGzipKb: Record<string, number>;
  vendorDefaultGzipKb: number;
  vendorTotalGzipKb: number;
  lazyEachGzipKb: number;
  lazyTotalGzipKb: number;
}

export declare const BUDGETS: BundleBudgets;
export declare function entryFiles(distDir: string): { js: string; css: string };
export declare function checkBundle(
  distDir: string,
  budgets?: BundleBudgets,
): { lines: string[]; failures: string[] };
