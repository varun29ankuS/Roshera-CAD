export interface Logger {
  info(message: string, detail?: Record<string, unknown>): void;
  warn(message: string, detail?: Record<string, unknown>): void;
  error(message: string, detail?: Record<string, unknown>): void;
}

function line(level: string, message: string, detail?: Record<string, unknown>): string {
  const base = `${new Date().toISOString()} ${level} ${message}`;
  return detail === undefined ? base : `${base} ${JSON.stringify(detail)}`;
}

export const consoleLogger: Logger = {
  info: (m, d) => console.log(line('INFO', m, d)),
  warn: (m, d) => console.warn(line('WARN', m, d)),
  error: (m, d) => console.error(line('ERROR', m, d)),
};
