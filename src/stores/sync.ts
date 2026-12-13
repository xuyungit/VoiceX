import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'

interface OverviewDeviceSyncInfo {
    deviceId: string
    deviceName: string
    platform: string
    isLocal: boolean
    lastSyncedAt: string | null
}

export interface SyncV2StatusSnapshot {
    configured: boolean
    spaceId: string | null
    serverUrl: string | null
    accountId: string | null
    deviceId: string
    deviceName: string
    status: string
    lastError: string | null
    lastSyncAt: string | null
    scopeHistory: boolean
    scopeEdits: boolean
    scopeSyncPending: boolean
    pendingOpsCount: number
    pendingStatsCount: number
    hasCredentials: boolean
    devices: OverviewDeviceSyncInfo[]
}

export interface PairSuccessResult {
    spaceId: string
    accountId: string
    serverId: string
    deviceId: string
    recoveryKey: string
    generatedNewRecoveryKey: boolean
}

export interface DeviceInviteResult {
    inviteCode: string
    expiresAt: string
}

const emptyV2Status = (): SyncV2StatusSnapshot => ({
    configured: false,
    spaceId: null,
    serverUrl: null,
    accountId: null,
    deviceId: '',
    deviceName: '',
    status: 'disabled',
    lastError: null,
    lastSyncAt: null,
    scopeHistory: false,
    scopeEdits: false,
    scopeSyncPending: false,
    pendingOpsCount: 0,
    pendingStatsCount: 0,
    hasCredentials: false,
    devices: [],
})

export const useSyncStore = defineStore('sync', () => {
    const v2Status = ref<SyncV2StatusSnapshot>(emptyV2Status())

    async function loadV2Status() {
        try {
            v2Status.value = await invoke<SyncV2StatusSnapshot>('sync_v2_get_status')
        } catch (error) {
            console.error('Failed to load Sync v2 status:', error)
        }
    }

    async function pairV2(params: {
        serverUrl: string
        pairingCode: string
        deviceName: string
        recoveryKey?: string
        scopeHistory: boolean
        scopeEdits: boolean
    }): Promise<PairSuccessResult> {
        const res = await invoke<PairSuccessResult>('sync_v2_pair', {
            serverUrl: params.serverUrl,
            pairingCode: params.pairingCode,
            deviceName: params.deviceName,
            recoveryKey: params.recoveryKey?.trim() ? params.recoveryKey.trim() : null,
            scopeHistory: params.scopeHistory,
            scopeEdits: params.scopeEdits,
        })
        await loadV2Status()
        return res
    }

    async function createV2DeviceInvite(): Promise<DeviceInviteResult> {
        return await invoke<DeviceInviteResult>('sync_v2_create_device_invite')
    }

    async function joinV2WithInvite(params: {
        inviteCode: string
        deviceName: string
        scopeHistory: boolean
        scopeEdits: boolean
    }): Promise<PairSuccessResult> {
        const res = await invoke<PairSuccessResult>('sync_v2_join_with_invite', {
            inviteCode: params.inviteCode,
            deviceName: params.deviceName,
            scopeHistory: params.scopeHistory,
            scopeEdits: params.scopeEdits,
        })
        await loadV2Status()
        return res
    }

    async function updateV2Scope(params: {
        syncHistory: boolean
        syncEdits: boolean
        deviceName?: string
    }) {
        v2Status.value = await invoke<SyncV2StatusSnapshot>('sync_v2_update_scope', {
            syncHistory: params.syncHistory,
            syncEdits: params.syncEdits,
            deviceName: params.deviceName ?? null,
        })
    }

    async function getV2RecoveryKey(): Promise<string | null> {
        return await invoke<string | null>('sync_v2_get_recovery_key')
    }

    async function importV2ExistingEdits(): Promise<number> {
        const count = await invoke<number>('sync_v2_import_existing_edits')
        await loadV2Status()
        return count
    }

    async function syncV2Now() {
        v2Status.value = await invoke<SyncV2StatusSnapshot>('sync_v2_sync_now')
    }

    async function removeV2Device(spaceId: string, deviceId: string) {
        v2Status.value = await invoke<SyncV2StatusSnapshot>('sync_v2_remove_device', { spaceId, deviceId })
    }

    async function disconnectV2(clearCredentials = false) {
        v2Status.value = await invoke<SyncV2StatusSnapshot>('sync_v2_disconnect', {
            clearCredentials,
        })
    }

    return {
        v2Status,
        loadV2Status,
        pairV2,
        createV2DeviceInvite,
        joinV2WithInvite,
        updateV2Scope,
        getV2RecoveryKey,
        importV2ExistingEdits,
        syncV2Now,
        disconnectV2,
        removeV2Device,
    }
})
