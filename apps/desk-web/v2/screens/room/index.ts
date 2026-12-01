/** Owner: room agent. Exports room (the live trade view). */
import type { ComponentType } from 'react';
import RoomScreen from './RoomScreen';

export const roomScreens: Record<'room', ComponentType> = { room: RoomScreen };
