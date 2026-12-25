import { createContext, useContext } from 'react';
import type { EngineClient } from './client';
import { HttpEngineClient } from './http';

export type { EngineClient } from './client';
export { EngineClientError } from './client';

export function createEngineClient(): EngineClient {
  const apiBase = import.meta.env.VITE_API_BASE ?? '';
  return new HttpEngineClient(apiBase);
}

export const EngineClientContext = createContext<EngineClient | null>(null);

export function useEngineClient(): EngineClient {
  const client = useContext(EngineClientContext);
  if (!client) {
    throw new Error('useEngineClient must be called inside EngineClientContext.Provider');
  }
  return client;
}
