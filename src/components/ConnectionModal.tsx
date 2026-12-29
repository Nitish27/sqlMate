import { useState, useEffect } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import { X, Database, Terminal, Loader2, Search, ArrowRight, ArrowLeft } from 'lucide-react';
import { clsx } from 'clsx';
import { twMerge } from 'tailwind-merge';
import { invoke } from '@tauri-apps/api/core';
import { v4 as uuidv4 } from 'uuid';
import { useDatabaseStore } from '../store/databaseStore';
import { useRecoveryStore } from '../store/recoveryStore';
import { parseRowDraftContext } from '../utils/rowDrafts';
import { connectionTargetChanged } from '../utils/connectionTarget';
import { connectionIdentity, safetyModeDescription, safetyModeLabel, requiresProtectionDowngradeConfirmation } from '../utils/connectionClarity';
import { requestReview } from '../utils/actionReview';
import { connectionErrorText, passwordPlaceholder } from '../utils/connectionCredentials';
import { resolveOpenTransactions } from '../utils/openTransactions';
import { aiAccessAfterEnvironmentChange, effectiveAiAccess } from '../utils/aiConnectionPolicy';
import { CONNECTION_TYPES, defaultConnectionPort, filterConnectionTypes, filterOtherDatabases, isReadOnlyPreview, moveConnectionTypeSelection, type ConnectionType, engineCan, isFileConnection } from '../utils/connectionTypes';
import { SshHostVerification } from './SshHostVerification';
import { MONGO_MECHANISMS, mongoFormBlocker, mongoFormError, mongoRouteBlocker, parseMongoUrl, type MongoAuth, type MongoRoute, type MongoSettings } from '../utils/mongoConnection';
import type { HostKeyCheck } from '../utils/sshHostTrust';

const cn = (...inputs: any[]) => twMerge(clsx(inputs));
const driverColor: Record<ConnectionType, string> = {
  Postgres: 'bg-blue-500/15 text-blue-700 dark:text-blue-400',
  MySql: 'bg-orange-500/15 text-orange-700 dark:text-orange-400',
  Sqlite: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-400',
  DuckDb: 'bg-amber-500/15 text-amber-700 dark:text-amber-400',
  SqlServer: 'bg-red-500/15 text-red-700 dark:text-red-400',
  ClickHouse: 'bg-yellow-500/15 text-yellow-700 dark:text-yellow-400',
  Redis: 'bg-rose-500/15 text-rose-700 dark:text-rose-400',
  MongoDb: 'bg-green-500/15 text-green-700 dark:text-green-400',
};
/** The same text as the backend's refusal, shown before the user tries. */
const REDIS_TLS_OVER_SSH = 'TLS over SSH is not supported for Redis yet: the tunnel ends at localhost, so the server certificate cannot be checked. Use one or the other.';

export const ConnectionModal = ({ open, onOpenChange }: { open: boolean, onOpenChange: (open: boolean) => void }) => {
  const [selectedType, setSelectedType] = useState<ConnectionType>('Postgres');
  const [step, setStep] = useState<'choose' | 'details'>('choose');
  const [driverSearch, setDriverSearch] = useState('');
  const [showOtherDatabases, setShowOtherDatabases] = useState(false);
  const [unsupportedChoice, setUnsupportedChoice] = useState<string | null>(null);
  const isLocalFile = isFileConnection(selectedType);
  const isSqlServer = selectedType === 'SqlServer';
  const isClickHouse = selectedType === 'ClickHouse';
  const isRedis = selectedType === 'Redis';
  const isMongo = selectedType === 'MongoDb';
  const readOnlyPreview = isReadOnlyPreview(selectedType);
  const aiAvailable = engineCan(selectedType).ai;
  const requiresVerifiedTls = readOnlyPreview;
  const supportsSsh = engineCan(selectedType).ssh;
  const [name, setName] = useState('');
  const [host, setHost] = useState('127.0.0.1');
  const [port, setPort] = useState('5432');
  const [user, setUser] = useState('');
  const [password, setPassword] = useState('');
  const [database, setDatabase] = useState('');
  
  // Advanced Metadata
  const [color, setColor] = useState('blue');
  const [tag, setTag] = useState<string>('local');

  // SSH Fields
  const [sshEnabled, setSshEnabled] = useState(false);
  const [sshHost, setSshHost] = useState('');
  const [sshPort, setSshPort] = useState('22');
  const [sshFingerprint, setSshFingerprint] = useState('');
  const [sshCheck, setSshCheck] = useState<HostKeyCheck | null>(null);
  const [sshChecking, setSshChecking] = useState(false);
  const [sshCheckError, setSshCheckError] = useState('');
  const [sshUser, setSshUser] = useState('');
  const [sshAuth, setSshAuth] = useState<'password' | 'key' | 'agent'>('password');
  const [sshPass, setSshPass] = useState('');
  const [sshKey, setSshKey] = useState('');

  // SSL Fields
  const [sslEnabled, setSslEnabled] = useState(false);
  const [sslMode, setSslMode] = useState('prefer');
  const [sslCA, setSslCA] = useState('');
  const [sslCert, setSslCert] = useState('');
  const [sslKey, setSslKey] = useState('');
  /** Redis and MongoDB always check the server certificate; there is no mode to pick. */
  const effectiveSslMode = requiresVerifiedTls || isRedis || isMongo ? 'verify-full' : sslMode;
  const redisTlsOverSsh = isRedis && sslEnabled && sshEnabled;

  // MongoDB Fields
  const [mongoSrv, setMongoSrv] = useState(false);
  const [mongoAuth, setMongoAuth] = useState<MongoAuth>('password');
  const [mongoMechanism, setMongoMechanism] = useState('');
  const [mongoAuthDb, setMongoAuthDb] = useState('');
  const [mongoOptions, setMongoOptions] = useState('');
  const [mongoRoute, setMongoRoute] = useState<MongoRoute>('replicaSet');
  const mongoSignsIn = mongoAuth === 'password' || mongoAuth === 'ldap';
  const mongoForm = { host, srv: mongoSrv, auth: mongoAuth, tls: sslEnabled, clientPem: sslCert, user: mongoSignsIn ? user : '', mechanism: mongoMechanism, options: mongoOptions, database, ssh: supportsSsh && sshEnabled, route: mongoRoute };
  /** A conflict the backend would refuse, shown at once; Test and Connect wait until it is fixed. */
  const mongoBlocker = isMongo ? mongoFormBlocker(mongoForm) : null;
  /** Shown beside SSH and TLS, where it is caused, rather than with the other MongoDB fields. */
  const mongoRouteConflict = isMongo ? mongoRouteBlocker(mongoForm) : null;
  const mongoSettings = (): MongoSettings => ({
    srv: mongoSrv,
    auth: mongoAuth,
    mechanism: mongoAuth === 'password' ? mongoMechanism || null : null,
    authDatabase: mongoAuth === 'password' ? mongoAuthDb.trim() || null : null,
    route: mongoRoute,
    options: mongoOptions.trim() || null,
  });

  const [loading, setLoading] = useState<'test' | 'connect' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [showImportUrl, setShowImportUrl] = useState(false);
  const [importUrl, setImportUrl] = useState('');
  const [editingId, setEditingId] = useState<string | null>(null);
  const [rememberCredentials, setRememberCredentials] = useState(false);
  const [previouslyRemembered, setPreviouslyRemembered] = useState(false);
  const [safetyMode, setSafetyMode] = useState<'Silent' | 'Alert' | 'Safe'>('Alert');
  const [aiEnabled, setAiEnabled] = useState(true);

  const { setActiveConnection, addConnection, updateConnection, savedConnections, tabs, prefilledConfig, setPrefilledConfig, connectionModalMode, setConnectionModalMode } = useDatabaseStore();
  const drafts = useRecoveryStore(state => state.drafts);
  const [testStatus, setTestStatus] = useState<{ result: 'success' | 'error'; fingerprint: string; target: string; message?: string } | null>(null);
  const testFingerprintFor = (sshHostKey: string) => JSON.stringify([editingId, selectedType, tag, host, port, user, password, database, rememberCredentials, sshEnabled, sshHost, sshPort, sshHostKey, sshUser, sshAuth, sshPass, sshKey, sslEnabled, sslMode, sslCA, sslCert, sslKey, mongoSrv, mongoAuth, mongoMechanism, mongoAuthDb, mongoOptions, mongoRoute]);
  const testFingerprint = testFingerprintFor(sshFingerprint);
  const currentTestStatus = testStatus?.fingerprint === testFingerprint ? testStatus : null;
  const identity = connectionIdentity({ name, type: selectedType, environment: tag, host, port: Number(port), database, mongo: isMongo ? { srv: mongoSrv } : null });
  const previousEnvironment = editingId ? savedConnections.find(connection => connection.id === editingId)?.environment : undefined;
  const pendingProductionTransition = Boolean(editingId && previousEnvironment !== 'production' && tag === 'production');
  const choosingType = step === 'choose' && !prefilledConfig && connectionModalMode !== 'url';
  const visibleTypes = filterConnectionTypes(driverSearch);
  const otherDatabases = filterOtherDatabases(driverSearch);
  const activeChoice = visibleTypes.find(type => type.id === selectedType) || visibleTypes[0];

  const chooseType = (type: ConnectionType) => {
    if (selectedType !== type && (isLocalFile || isFileConnection(type) || isRedis || type === 'Redis' || isMongo || type === 'MongoDb')) setDatabase(type === 'Redis' ? '0' : '');
    setSelectedType(type);
    if (!isFileConnection(type)) setPort(String(defaultConnectionPort(type)));
    setError(null);
    setTestStatus(null);
  };

  const continueToDetails = () => {
    if (!activeChoice) return;
    chooseType(activeChoice.id);
    setStep('details');
  };

  const resetForm = () => {
    setSelectedType('Postgres');
    setStep('choose');
    setDriverSearch('');
    setShowOtherDatabases(false);
    setUnsupportedChoice(null);
    setName('');
    setHost('127.0.0.1');
    setPort('5432');
    setUser('');
    setPassword('');
    setDatabase('');
    setColor('blue');
    setTag('local');
    setSshEnabled(false);
    setSshHost('');
    setSshPort('22');
    setSshFingerprint('');
    setSshCheck(null);
    setSshCheckError('');
    setSshUser('');
    setSshAuth('password');
    setSshPass('');
    setSshKey('');
    setSslEnabled(false);
    setSslMode('prefer');
    setSslCA('');
    setSslCert('');
    setSslKey('');
    setMongoSrv(false);
    setMongoAuth('password');
    setMongoMechanism('');
    setMongoAuthDb('');
    setMongoOptions('');
    setMongoRoute('replicaSet');
    setLoading(null);
    setEditingId(null);
    setRememberCredentials(false);
    setPreviouslyRemembered(false);
    setSafetyMode('Alert');
    setAiEnabled(true);
    setError(null);
    setShowImportUrl(false);
    setImportUrl('');
    setTestStatus(null);
  };

  // Reset form when modal opens
  useEffect(() => {
    if (open) {
      resetForm();
    }
  }, [open]);

  // Sync with connectionModalMode from store
  useEffect(() => {
    if (open && connectionModalMode === 'url') {
      setShowImportUrl(true);
      setStep('details');
      setConnectionModalMode('manual');
    }
  }, [open, connectionModalMode, setConnectionModalMode]);

  // Sync with prefilledConfig from store
  useEffect(() => {
    if (prefilledConfig && open) {
      setStep('details');
      setEditingId(prefilledConfig.id || null);
      setSelectedType(prefilledConfig.db_type || 'Postgres');
      setName(prefilledConfig.name || '');
      setHost(prefilledConfig.host || '127.0.0.1');
      setPort(String(prefilledConfig.port || defaultConnectionPort(prefilledConfig.db_type)));
      setUser(prefilledConfig.username || '');
      setDatabase(prefilledConfig.database || '');
      setColor(prefilledConfig.color_tag || 'blue');
      setTag(prefilledConfig.environment || 'local');
      setSshEnabled(Boolean(prefilledConfig.ssh_enabled));
      setSshHost(prefilledConfig.ssh_host || '');
      setSshPort(String(prefilledConfig.ssh_port || 22));
      setSshFingerprint(prefilledConfig.ssh_host_fingerprint || '');
      setSshCheck(null);
      setSshCheckError('');
      setSshUser(prefilledConfig.ssh_username || '');
      setSshAuth(prefilledConfig.ssh_auth_method || 'password');
      setSshKey(prefilledConfig.ssh_private_key_path || '');
      setSslEnabled(Boolean(prefilledConfig.ssl_enabled));
      setSslMode(prefilledConfig.ssl_mode || 'prefer');
      setSslCA(prefilledConfig.ssl_ca_path || '');
      setSslCert(prefilledConfig.ssl_cert_path || '');
      setSslKey(prefilledConfig.ssl_key_path || '');
      const mongo: MongoSettings | undefined = prefilledConfig.mongo;
      setMongoSrv(Boolean(mongo?.srv));
      setMongoAuth(mongo?.auth ?? (prefilledConfig.username ? 'password' : 'none'));
      setMongoMechanism(mongo?.mechanism || '');
      setMongoAuthDb(mongo?.authDatabase || '');
      setMongoOptions(mongo?.options || '');
      setMongoRoute(mongo?.route ?? 'replicaSet');
      setRememberCredentials(Boolean(prefilledConfig.rememberCredentials));
      setPreviouslyRemembered(Boolean(prefilledConfig.rememberCredentials));
      setSafetyMode(prefilledConfig.safety_mode || 'Silent');
      setAiEnabled(effectiveAiAccess(prefilledConfig.environment || 'local', prefilledConfig.ai_enabled));
      
      // Clear after consuming
      setPrefilledConfig(null);
    }
  }, [prefilledConfig, open, setPrefilledConfig]);

  const getConfig = (sshHostKey = sshFingerprint) => ({
    id: editingId || uuidv4(),
    name: name || 'Untitled Connection',
    db_type: selectedType,
    host: isLocalFile ? null : host,
    // An SRV name carries its own ports.
    port: isLocalFile || (isMongo && mongoSrv) ? null : parseInt(port),
    username: isLocalFile ? null : isRedis ? user.trim() || null : isMongo ? mongoUser() : user,
    database: isRedis ? database.trim() || '0' : isMongo ? database.trim() || null : database,
    ssl_enabled: requiresVerifiedTls || (!isLocalFile && sslEnabled),
    ssl_mode: effectiveSslMode,
    ssl_ca_path: sslCA || null,
    ssl_cert_path: !requiresVerifiedTls ? sslCert || null : null,
    // MongoDB takes the certificate and its key as one PEM file.
    ssl_key_path: !requiresVerifiedTls && !isMongo ? sslKey || null : null,
    ssh_enabled: supportsSsh && sshEnabled,
    ssh_host: supportsSsh && sshEnabled ? sshHost.trim() || null : null,
    ssh_port: supportsSsh && sshEnabled ? Number(sshPort) : null,
    ssh_host_fingerprint: supportsSsh && sshEnabled ? sshHostKey || null : null,
    ssh_username: supportsSsh && sshEnabled ? sshUser || null : null,
    ssh_auth_method: sshAuth,
    ssh_password: supportsSsh && sshEnabled && sshAuth !== 'agent' ? sshPass || null : null,
    ssh_private_key_path: supportsSsh && sshEnabled && sshAuth === 'key' ? sshKey || null : null,
    environment: tag,
    color_tag: color,
    safety_mode: readOnlyPreview ? 'Safe' : safetyMode,
    ai_enabled: readOnlyPreview || !aiAvailable ? false : aiEnabled,
    mongo: isMongo ? mongoSettings() : null,
  });

  /** X.509 takes the user from the certificate, and None has none. */
  function mongoUser() {
    return mongoSignsIn ? user.trim() || null : null;
  }

  const validateForm = (): string | null => {
    if (isRedis) {
      if (!/^\d+$/.test(database.trim())) return 'Enter a database index, such as 0.';
      if (redisTlsOverSsh) return REDIS_TLS_OVER_SSH;
    } else if (isMongo) {
      const problem = mongoFormError(mongoForm);
      if (problem) return problem;
    } else if (!database.trim()) return isLocalFile ? 'Choose a database file.' : 'Enter a database name.';
    if (!isLocalFile) {
      if (!host.trim()) return 'Enter a database host.';
      if (!(isMongo && mongoSrv) && (!Number.isInteger(Number(port)) || Number(port) < 1 || Number(port) > 65535)) return 'Enter a valid database port (1-65535).';
      // Redis signs in as `default` without a user; MongoDB checked its own sign-in above.
      if (!isRedis && !isMongo && !user.trim()) return 'Enter a database user.';
      if (supportsSsh && sshEnabled) {
        if (!sshHost.trim() || !sshUser.trim()) return 'Enter an SSH host and user.';
        if (!Number.isInteger(Number(sshPort)) || Number(sshPort) < 1 || Number(sshPort) > 65535) return 'Enter a valid SSH port (1-65535).';
        if (sshAuth === 'key' && !sshKey.trim()) return 'Choose an SSH private key.';
      }
      if (!requiresVerifiedTls && !isMongo && sslEnabled && Boolean(sslCert) !== Boolean(sslKey)) return 'Choose both a client certificate and private key.';
      if (supportsSsh && sslEnabled && sshEnabled && sslMode === 'verify-full') return 'Verify-full is not supported over SSH forwarding. Use verify-ca or connect directly.';
    }
    return null;
  };

  const targetCandidate = (previous: typeof savedConnections[number]) => ({
    ...previous, type: selectedType, host, port: Number(port), username: isMongo ? mongoUser() ?? undefined : user,
    database: isMongo ? database.trim() || undefined : database, ssh_enabled: supportsSsh && sshEnabled,
    mongo: isMongo ? mongoSettings() : undefined,
    ssh_host: sshHost, ssh_port: Number(sshPort), ssh_username: sshUser,
    ssh_auth_method: sshAuth, ssh_private_key_path: sshKey,
  });

  const canSaveMetadataOnly = (previous: typeof savedConnections[number] | undefined, sshHostKey = sshFingerprint): boolean => {
    if (!previous || password || sshPass || connectionTargetChanged(previous, targetCandidate(previous))) return false;
    if (supportsSsh && sshEnabled && (previous.ssh_host_fingerprint || '') !== sshHostKey) return false;
    if (Boolean(previous.rememberCredentials) !== (!isLocalFile && rememberCredentials)) return false;
    if (requiresVerifiedTls) return Boolean(previous.ssl_enabled) && previous.ssl_mode === 'verify-full' && (previous.ssl_ca_path || '') === sslCA;
    if (Boolean(previous.ssl_enabled) !== (!isLocalFile && sslEnabled)) return false;
    if (!sslEnabled || isLocalFile) return true;
    return (previous.ssl_mode || 'prefer') === effectiveSslMode
      && (previous.ssl_ca_path || '') === sslCA
      && (previous.ssl_cert_path || '') === sslCert
      && (previous.ssl_key_path || '') === sslKey;
  };

  const importMongoUrl = () => {
    const parsed = parseMongoUrl(importUrl);
    if (!parsed.ok) { setError(parsed.error); return; }
    const { value } = parsed;
    chooseType('MongoDb');
    setHost(value.host);
    setPort(String(value.port ?? defaultConnectionPort('MongoDb')));
    setUser(value.username ?? '');
    setPassword(value.password ?? '');
    setDatabase(value.database ?? '');
    setSslEnabled(value.tls);
    setSslCA(value.caFile ?? '');
    setSslCert(value.clientPem ?? '');
    setSslKey('');
    setMongoSrv(value.mongo.srv);
    setMongoAuth(value.mongo.auth);
    setMongoMechanism(value.mongo.mechanism ?? '');
    setMongoAuthDb(value.mongo.authDatabase ?? '');
    setMongoOptions(value.mongo.options ?? '');
    setShowImportUrl(false);
    setImportUrl('');
    setError(null);
  };

  const handleUrlImport = async () => {
    if (/^mongodb(\+srv)?:\/\//i.test(importUrl.trim())) { importMongoUrl(); return; }
    const { parseConnectionUrl } = await import('../utils/urlParser');
    const parsed = parseConnectionUrl(importUrl);
    if (!parsed) {
      setError("Invalid connection URL format");
      return;
    }

    // Apply parsed values
    if (parsed.db_type) setSelectedType(parsed.db_type);
    if (parsed.host) setHost(parsed.host);
    if (parsed.port) setPort(parsed.port.toString());
    if (parsed.username) setUser(parsed.username);
    if (parsed.password) setPassword(parsed.password);
    if (parsed.database) setDatabase(parsed.database);
    setSslEnabled(Boolean(parsed.ssl_enabled));
    if (parsed.ssl_mode) setSslMode(parsed.ssl_mode);

    setShowImportUrl(false);
    setImportUrl('');
    setError(null);
  };

  const usesSsh = supportsSsh && sshEnabled && !isLocalFile;

  const checkSshHost = async (): Promise<HostKeyCheck | null> => {
    setSshChecking(true);
    setSshCheck(null);
    setSshCheckError('');
    try {
      const check = await invoke<HostKeyCheck>('inspect_ssh_host_key', {
        host: sshHost.trim(), port: Number(sshPort), saved: sshFingerprint || null,
      });
      setSshCheck(check);
      if (check.trust === 'known_hosts') setSshFingerprint(check.key);
      return check;
    } catch (err) {
      setSshCheckError(String(err));
      return null;
    } finally {
      setSshChecking(false);
    }
  };

  /** The SSH key to trust for this attempt, or undefined when the user must answer first. */
  const ensureSshTrust = async (): Promise<string | undefined> => {
    if (!usesSsh) return '';
    if (sshFingerprint) return sshFingerprint;
    const check = await checkSshHost();
    if (check?.trust === 'known_hosts') return check.key;
    setError(check
      ? 'Confirm the SSH server\'s key in the SSH section below.'
      : 'The SSH server could not be checked. See the SSH section below.');
    document.getElementById('ssh-host-verification')?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    return undefined;
  };

  const handleTestConnection = async () => {
    const validationError = validateForm();
    if (validationError) { setError(validationError); return; }
    setLoading('test');
    setTestStatus(null);
    setError(null);
    const sshHostKey = await ensureSshTrust();
    if (sshHostKey === undefined) { setLoading(null); return; }
    const fingerprint = testFingerprintFor(sshHostKey || sshFingerprint);
    const target = identity.target;
    try {
      const shouldRemember = !isLocalFile && rememberCredentials;
      await invoke('test_connection', { config: getConfig(sshHostKey), password: editingId && shouldRemember && !password ? null : password, rememberCredentials: shouldRemember });
      setTestStatus({ result: 'success', fingerprint, target });
    } catch (err: any) {
      console.error(err);
      setTestStatus({ result: 'error', fingerprint, target, message: connectionErrorText(err) });
    } finally {
      setLoading(null);
    }
  };

  const handleConnect = async () => {
    const validationError = validateForm();
    if (validationError) { setError(validationError); return; }
    const previous = editingId ? savedConnections.find(connection => connection.id === editingId) : null;
    if (previous) {
      const hasWorkspace = tabs.some(tab => tab.connectionId === editingId)
        || drafts.some(draft => parseRowDraftContext(draft.context)?.[0] === editingId);
      if (hasWorkspace && connectionTargetChanged(previous, targetCandidate(previous))) {
        setError('This connection has open tabs or pending row edits. Close its tabs and resolve drafts before changing its database target.');
        return;
      }
    }
    setLoading('connect');
    setError(null);
    setTestStatus(null);
    const sshHostKey = await ensureSshTrust();
    if (sshHostKey === undefined) { setLoading(null); return; }
    try {
      const config = getConfig(sshHostKey);
      const shouldRemember = !isLocalFile && rememberCredentials;
      const savedConnection = {
        id: config.id,
        name: config.name,
        type: config.db_type,
        host: config.host || undefined,
        port: config.port || undefined,
        username: config.username || undefined,
        database: config.database || undefined,
        ssl_enabled: config.ssl_enabled,
        ssl_mode: config.ssl_mode,
        ssl_ca_path: !isLocalFile ? sslCA || undefined : undefined,
        ssl_cert_path: config.ssl_cert_path || undefined,
        ssl_key_path: config.ssl_key_path || undefined,
        ssh_enabled: config.ssh_enabled,
        ssh_host: config.ssh_host || undefined,
        ssh_port: config.ssh_port || undefined,
        ssh_host_fingerprint: config.ssh_host_fingerprint || undefined,
        ssh_username: config.ssh_username || undefined,
        ssh_auth_method: config.ssh_auth_method,
        ssh_private_key_path: config.ssh_private_key_path || undefined,
        environment: tag as 'local' | 'test' | 'dev' | 'staging' | 'production',
        color: color,
        safetyMode: config.safety_mode,
        aiEnabled: config.ai_enabled,
        rememberCredentials: shouldRemember,
        mongo: config.mongo ?? undefined,
      };
      if (previous && canSaveMetadataOnly(previous, sshHostKey)) {
        if (useDatabaseStore.getState().openConnectionIds.includes(previous.id)
          && config.safety_mode !== (previous.safetyMode || 'Silent')) {
          await invoke('set_connection_safety_mode', { connectionId: previous.id, mode: config.safety_mode });
        }
        if (useDatabaseStore.getState().openConnectionIds.includes(previous.id)) {
          savedConnection.aiEnabled = await invoke<boolean>('set_connection_ai_metadata', {
            connectionId: previous.id, environment: tag, aiEnabled: config.ai_enabled,
          });
        }
        updateConnection(previous.id, savedConnection);
        onOpenChange(false);
        return;
      }
      if (editingId && !await resolveOpenTransactions(
        useDatabaseStore.getState().tabs.filter(tab => tab.connectionId === editingId), 'Reconnecting')) return;
      await invoke('connect', {
        config,
        password: editingId && shouldRemember && !password ? null : password,
        rememberCredentials: shouldRemember,
        clearCredentials: editingId && previouslyRemembered && !shouldRemember,
      });
      if (editingId) updateConnection(editingId, savedConnection);
      else addConnection(savedConnection);

      setActiveConnection(config.id);
      onOpenChange(false);
    } catch (err: any) {
      console.error(err);
      if (editingId && String(err).includes('CREDENTIAL_STORAGE_FAILED')) {
        await useDatabaseStore.getState().closeConnectionFromRail(editingId, true);
      }
      setError(connectionErrorText(err));
    } finally {
      setLoading(null);
    }
  };

  const pickFile = async (setter: (val: string) => void) => {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const selected = await open({
      multiple: false,
      directory: false,
    });
    if (selected && typeof selected === 'string') {
      setter(selected);
    }
  };

  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 bg-black/50 backdrop-blur-sm z-50 animate-in fade-in duration-200" />
        <Dialog.Content className={cn("fixed left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 max-h-[90vh] bg-background border border-border rounded-lg shadow-2xl z-50 focus:outline-none animate-in zoom-in-95 duration-200 overflow-hidden flex flex-col", choosingType ? "w-[min(760px,calc(100vw-2rem))] h-[min(650px,90vh)]" : "w-[min(650px,calc(100vw-2rem))] h-[600px]") }>
          {/* Header */}
          <div className="flex items-center justify-between p-4 border-b border-border shrink-0">
             <div className="flex items-center gap-2">
               <div className={cn("w-3 h-3 rounded-sm shadow-sm", {
                 'bg-gray-400': color === 'gray',
                 'bg-blue-500': color === 'blue',
                 'bg-orange-500': color === 'orange',
                 'bg-green-500': color === 'green',
                 'bg-red-500': color === 'red',
                 'bg-purple-500': color === 'purple',
               })} />
               <div>
                 <Dialog.Title className="text-sm font-semibold text-text-primary">
                   {choosingType ? 'Choose a database' : `${editingId ? 'Edit' : 'New'} ${CONNECTION_TYPES.find(type => type.id === selectedType)?.name} Connection`}
                 </Dialog.Title>
                 {choosingType && <Dialog.Description className="text-[11px] text-text-secondary mt-0.5">Pick a supported database to set up a connection.</Dialog.Description>}
               </div>
             </div>
             <div className="flex items-center gap-3">
               {!choosingType && !editingId && (
                 <button onClick={() => { setStep('choose'); setShowImportUrl(false); setError(null); }} className="flex items-center gap-1 text-[11px] text-text-secondary hover:text-text-primary transition-colors">
                   <ArrowLeft size={13} /> Types
                 </button>
               )}
               <Dialog.Close aria-label="Close connection form" className="text-text-secondary hover:text-text-primary transition-colors">
                 <X size={16} />
               </Dialog.Close>
             </div>
          </div>

          {choosingType ? (
            <div className="flex-1 min-h-0 overflow-y-auto p-5 sm:p-6 custom-scrollbar">
              <label className="relative block">
                <Search size={16} className="absolute left-3 top-1/2 -translate-y-1/2 text-text-muted" />
                <input
                  autoFocus
                  aria-label="Search database types"
                  type="search"
                  value={driverSearch}
                  onChange={event => { setDriverSearch(event.target.value); setUnsupportedChoice(null); }}
                  onKeyDown={event => {
                    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                      event.preventDefault();
                      const currentIndex = visibleTypes.findIndex(type => type.id === activeChoice?.id);
                      const nextIndex = moveConnectionTypeSelection(currentIndex < 0 ? 0 : currentIndex, visibleTypes.length, event.key === 'ArrowDown' ? 1 : -1);
                      if (visibleTypes[nextIndex]) setSelectedType(visibleTypes[nextIndex].id);
                    }
                    if (event.key === 'Enter') { event.preventDefault(); continueToDetails(); }
                  }}
                  placeholder="Search database types..."
                  className="w-full rounded-lg border border-border-strong bg-sidebar py-2.5 pl-10 pr-4 text-sm text-text-primary placeholder:text-text-muted outline-none focus:border-accent focus:ring-1 focus:ring-accent"
                />
              </label>

              <div className="mt-6 flex items-center justify-between gap-3">
                <h3 className="text-[11px] font-semibold uppercase tracking-[0.16em] text-text-secondary">Available now</h3>
                <span className="text-[11px] text-text-muted">{visibleTypes.length} {visibleTypes.length === 1 ? 'driver' : 'drivers'}</span>
              </div>
              {visibleTypes.length > 0 ? (
                <div className="mt-3 grid grid-cols-1 sm:grid-cols-2 gap-3">
                  {visibleTypes.map(type => {
                    const Icon = type.kind === 'file' && type.id === 'Sqlite' ? Terminal : Database;
                    return (
                      <button
                        key={type.id}
                        type="button"
                        aria-pressed={activeChoice?.id === type.id}
                        onClick={() => { setSelectedType(type.id); setUnsupportedChoice(null); }}
                        onDoubleClick={() => { chooseType(type.id); setStep('details'); }}
                        className={cn("flex min-h-[88px] items-center gap-3 rounded-xl border p-3.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent", activeChoice?.id === type.id ? "border-accent bg-accent/10" : "border-border-strong bg-sidebar hover:border-text-muted hover:bg-surface")}
                      >
                        <span className={cn('flex h-11 w-11 shrink-0 items-center justify-center rounded-lg', driverColor[type.id])}><Icon size={21} /></span>
                        <span className="min-w-0">
                          <span className="block text-sm font-semibold text-text-primary">{type.name}</span>
                          <span className="mt-0.5 block text-[11px] leading-snug text-text-secondary">{type.description}</span>
                        </span>
                      </button>
                    );
                  })}
                </div>
              ) : (
                <p className="mt-3 rounded-lg border border-border bg-sidebar px-4 py-5 text-sm text-text-secondary">No supported driver matches this search.</p>
              )}

              <div className="mt-6 border-t border-border pt-4">
                {driverSearch.trim() ? (
                  <div className="flex items-center justify-between gap-3 text-[11px] font-semibold uppercase tracking-[0.16em] text-text-secondary">
                    <span>Other databases <span className="normal-case tracking-normal font-normal">(not supported yet)</span></span>
                    <span className="normal-case tracking-normal font-normal">{otherDatabases.length} matches</span>
                  </div>
                ) : (
                  <button
                    type="button"
                    aria-expanded={showOtherDatabases}
                    onClick={() => setShowOtherDatabases(value => !value)}
                    className="flex w-full items-center justify-between gap-3 text-left text-[11px] font-semibold uppercase tracking-[0.16em] text-text-secondary hover:text-text-primary"
                  >
                    <span>Other databases <span className="normal-case tracking-normal font-normal">(not supported yet)</span></span>
                    <span className="normal-case tracking-normal font-normal">{showOtherDatabases ? 'Hide' : 'Show all'}</span>
                  </button>
                )}
                {(Boolean(driverSearch.trim()) || showOtherDatabases) && (
                  otherDatabases.length > 0 ? (
                    <div className="mt-3 flex flex-wrap gap-2">
                      {otherDatabases.map(name => (
                        <button
                          key={name}
                          type="button"
                          onClick={() => setUnsupportedChoice(name)}
                          className="rounded-md border border-border-strong bg-sidebar px-2.5 py-1.5 text-xs text-text-secondary hover:border-text-muted hover:text-text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent"
                        >
                          {name} <span className="ml-1 text-[10px] text-text-muted">Not yet</span>
                        </button>
                      ))}
                    </div>
                  ) : <p className="mt-3 text-xs text-text-muted">No other database matches this search.</p>
                )}
                {unsupportedChoice && (
                  <p role="status" className="mt-3 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-warning-text">
                    {unsupportedChoice} is not supported in this version. We are evaluating more database drivers; choose an available driver to connect today.
                  </p>
                )}
              </div>
            </div>
          ) : (
          <div className="flex flex-col sm:flex-row flex-1 min-h-0">
            {/* Sidebar with DB types */}
            <div className="w-full sm:w-44 shrink-0 bg-background border-b sm:border-b-0 sm:border-r border-border p-3 flex flex-row sm:flex-col gap-1 overflow-x-auto">
               <h3 className="hidden sm:block text-[10px] font-bold text-text-muted uppercase tracking-widest mb-2 px-2">Drivers</h3>
               {CONNECTION_TYPES.map((type) => (
                 <button
                   key={type.id}
                   type="button"
                   aria-label={type.name}
                   title={type.name}
                   aria-pressed={selectedType === type.id}
                   onClick={() => chooseType(type.id)}
                   className={cn(
                     "flex shrink-0 items-center gap-2 whitespace-nowrap rounded px-3 py-1.5 text-left text-[13px] transition-all",
                     selectedType === type.id ? "bg-surface-elevated text-text-primary shadow-sm" : "text-text-secondary hover:bg-sidebar"
                   )}
                 >
                   {type.id === 'Sqlite' ? <Terminal size={13} className="shrink-0" /> : <Database size={13} className="shrink-0" />}
                   {type.id === 'SqlServer' ? 'SQL Server' : type.id === 'MySql' ? 'MySQL' : type.name}
                 </button>
               ))}

               <div className="sm:mt-auto sm:pt-4 flex flex-col gap-2 shrink-0">
                 <button
                   onClick={() => {
                     setShowImportUrl(!showImportUrl);
                     setError(null);
                   }}
                   className={cn(
                     "flex items-center gap-2 px-3 py-1.5 rounded text-[11px] font-bold transition-all",
                     showImportUrl ? "bg-accent/20 text-accent" : "text-text-muted hover:text-text-primary"
                   )}
                 >
                   Import from URL
                 </button>
               </div>
            </div>

            {/* Form Area or URL Import Area */}
            <div className="flex-1 flex flex-col overflow-y-auto bg-background">
              {showImportUrl ? (
                <div className="p-8 flex flex-col gap-6 animate-in slide-in-from-right-4 duration-300">
                  <div className="space-y-2">
                    <h2 className="text-lg font-semibold text-text-primary">Import from URL</h2>
                    <p className="text-xs text-text-muted leading-relaxed">
                      Paste a standard database connection string (e.g., <code className="text-accent/80">postgres://user:pass@host:port/db</code>, <code className="text-accent/80">redis://user:pass@host:6379/0</code> or <code className="text-accent/80">mongodb+srv://user:pass@cluster.example.net/db</code>). 
                      The form will be automatically populated based on the URL provided.
                    </p>
                  </div>

                  <div className="space-y-4">
                    <div className="space-y-2">
                      <label htmlFor="connection-url" className="text-[10px] font-bold text-text-secondary uppercase tracking-widest text-left block">Connection URL</label>
                      <textarea 
                        id="connection-url"
                        className="w-full h-32 bg-background border border-border rounded-lg p-3 text-[13px] text-text-primary focus:outline-none focus:border-accent/40 focus:bg-sidebar transition-all overflow-hidden resize-none font-mono"
                        placeholder="postgres://user:password@localhost:5432/mydb"
                        value={importUrl}
                        onChange={(e) => setImportUrl(e.target.value)}
                        autoFocus
                      />
                    </div>

                    {error && (
                      <div role="alert" className="text-[11px] text-danger-text bg-red-500/10 border border-red-500/20 p-2 rounded animate-in slide-in-from-top-1">
                        {error}
                      </div>
                    )}

                    <div className="flex justify-end gap-3 mt-4">
                      <button 
                        onClick={() => {
                          setShowImportUrl(false);
                          setError(null);
                        }}
                        className="px-4 py-2 text-xs text-text-secondary hover:bg-hover rounded transition-colors"
                      >
                        Cancel
                      </button>
                      <button 
                        onClick={handleUrlImport}
                        disabled={!importUrl.trim()}
                        className="px-6 py-2 text-xs bg-accent text-white font-bold rounded hover:bg-accent/90 transition-all shadow-lg disabled:opacity-50"
                      >
                        Import Connection
                      </button>
                    </div>
                  </div>
                </div>
              ) : (
                <div className="p-6 space-y-5 animate-in fade-in duration-300">
                  {error && (
                    <div role="alert" className="text-[11px] text-danger-text bg-red-500/10 border border-red-500/20 p-2 rounded animate-in slide-in-from-top-1">
                      {error}
                    </div>
                  )}
                  {currentTestStatus?.result === 'error' && (
                    <div role="alert" className="text-[11px] text-danger-text bg-red-500/10 border border-red-500/20 p-2 rounded">
                      Could not connect to {currentTestStatus.target}: {currentTestStatus.message}
                    </div>
                  )}
                  {currentTestStatus?.result === 'success' && (
                    <div role="status" className="text-[11px] text-success-text bg-green-500/10 border border-green-500/20 p-2 rounded animate-in slide-in-from-top-1">
                      Test passed for {currentTestStatus.target}. This did not save or open the connection.
                    </div>
                  )}
                  <div className="rounded border border-border bg-sidebar px-3 py-2 text-[11px] text-text-primary" aria-label="Connection target preview">
                    <span className="font-semibold text-text-primary">{identity.environment}</span>
                    <span className="mx-2 text-text-muted">|</span>
                    <span className="break-all">{identity.target}</span>
                    <p className="mt-1 text-text-muted">Environment is a label you choose, not a verification of the server.</p>
                  </div>
                  
                  {/* Visual Metadata Row */}
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                    <div className="space-y-1.5">
                      <label htmlFor="connection-name" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Name</label>
                      <input 
                        id="connection-name"
                        className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent focus:outline-none transition-all"
                        placeholder="My Database"
                        value={name}
                        onChange={(e) => setName(e.target.value)}
                      />
                    </div>
                    <div className="space-y-1.5">
                      <label htmlFor="connection-environment" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Environment / Color</label>
                      <div className="flex items-center gap-2 h-[34px]">
                        <div className="flex gap-1.5 bg-sidebar p-1 rounded border border-border">
                          {['gray', 'blue', 'orange', 'green', 'red', 'purple'].map((c) => (
                            <button
                              key={c}
                              aria-label={`${c} connection color`}
                              aria-pressed={color === c}
                              onClick={() => setColor(c)}
                              className={cn(
                                "w-4 h-4 rounded-sm transition-transform hover:scale-110",
                                {
                                  'bg-gray-400': c === 'gray',
                                  'bg-blue-500': c === 'blue',
                                  'bg-orange-500': c === 'orange',
                                  'bg-green-500': c === 'green',
                                  'bg-red-500': c === 'red',
                                  'bg-purple-500': c === 'purple',
                                  'ring-1 ring-text-primary ring-offset-1 ring-offset-sidebar': color === c
                                }
                              )}
                            />
                          ))}
                        </div>
                        <select 
                          id="connection-environment"
                          value={tag}
                          onChange={(e) => {
                            setAiEnabled(current => aiAccessAfterEnvironmentChange(tag, e.target.value, current));
                            setTag(e.target.value);
                          }}
                          className="bg-sidebar border border-border rounded px-2 py-1.5 text-xs text-text-primary focus:outline-none appearance-none flex-1"
                        >
                          <option value="local">local</option>
                          <option value="test">test</option>
                          <option value="dev">dev</option>
                          <option value="staging">staging</option>
                          <option value="production">production</option>
                        </select>
                      </div>
                    </div>
                  </div>
                  {editingId && previouslyRemembered && (!rememberCredentials || isLocalFile) && (
                    <p className="text-[11px] text-warning-text">Saved keychain passwords will be removed. For server connections, re-enter passwords before connecting.</p>
                  )}

                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                    <label className="space-y-1.5 text-[10px] font-bold text-text-secondary uppercase tracking-tighter">
                      Write protection
                      <select value={readOnlyPreview ? 'Safe' : safetyMode} disabled={readOnlyPreview} onChange={async (e) => {
                        const next = e.target.value as typeof safetyMode;
                        if (requiresProtectionDowngradeConfirmation(safetyMode, next) && await requestReview({
                          title: 'Lower write protection?', description: `${identity.description}\n${safetyModeDescription(next, selectedType)}`,
                          actions: [{ id: 'lower', label: 'Lower protection', destructive: true }],
                        }) !== 'lower') return;
                        setSafetyMode(next);
                      }} className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary normal-case">
                        <option value="Safe">{safetyModeLabel.Safe}</option>
                        <option value="Alert">{safetyModeLabel.Alert}</option>
                        <option value="Silent">{safetyModeLabel.Silent}</option>
                      </select>
                      <span className="block text-[11px] font-normal normal-case tracking-normal text-text-muted">{isClickHouse ? 'Use a login with readonly = 1 and SELECT access.' : isSqlServer ? 'Use a SQL login with read-only permissions.' : selectedType === 'DuckDb' && safetyMode === 'Safe' ? 'The file is opened read-only, and queries cannot read other files.' : safetyModeDescription(safetyMode, selectedType)}</span>
                    </label>
                    {!isLocalFile && (
                      <label className="flex items-center gap-2 self-end min-h-[34px] text-xs text-text-primary normal-case">
                        <input type="checkbox" checked={rememberCredentials} onChange={(e) => setRememberCredentials(e.target.checked)} />
                        Remember passwords in OS keychain
                      </label>
                    )}
                  </div>
                  <label className="flex items-start gap-2 rounded border border-border bg-sidebar px-3 py-2 text-xs text-text-primary">
                    <input
                      type="checkbox"
                      checked={!readOnlyPreview && aiAvailable && aiEnabled}
                      disabled={pendingProductionTransition || readOnlyPreview || !aiAvailable}
                      onChange={(event) => setAiEnabled(event.target.checked)}
                      className="mt-0.5"
                    />
                    <span>
                      Allow AI assistance for this connection
                      <span className="block mt-1 text-[11px] text-text-muted">
                        {readOnlyPreview ? 'AI is disabled for this preview.' : !aiAvailable ? 'AI assistance is not available for this database.' : pendingProductionTransition
                          ? 'Save the production tag first, then reopen this connection to explicitly enable AI.'
                          : 'AI may send schema details and prompts when you use it. Production connections require explicit opt-in.'}
                      </span>
                    </span>
                  </label>

                  {/* Connection Core Fields */}
                  {!isLocalFile ? (
                    <>
                      {isMongo && (
                        <div className="grid grid-cols-2 gap-3">
                          <div className="space-y-1.5">
                            <label htmlFor="mongo-connection" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Connection</label>
                            <select id="mongo-connection" value={mongoSrv ? 'srv' : 'standard'} onChange={(e) => {
                              const srv = e.target.value === 'srv';
                              setMongoSrv(srv);
                              // SRV records usually point at TLS servers, such as every Atlas cluster.
                              if (srv) setSslEnabled(true);
                            }} className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary outline-none">
                              <option value="standard">Standard (host list)</option>
                              <option value="srv">SRV (mongodb+srv)</option>
                            </select>
                          </div>
                          <div className="space-y-1.5">
                            <label htmlFor="mongo-auth" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Authentication</label>
                            <select id="mongo-auth" value={mongoAuth} onChange={(e) => setMongoAuth(e.target.value as MongoAuth)} className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary outline-none">
                              <option value="none">None</option>
                              <option value="password">Username and password</option>
                              <option value="x509">X.509 certificate</option>
                              <option value="ldap">LDAP (PLAIN)</option>
                            </select>
                          </div>
                        </div>
                      )}
                      <div className="grid grid-cols-3 gap-3">
                        <div className={cn(isMongo && mongoSrv ? 'col-span-3' : 'col-span-2', 'space-y-1.5')}>
                          <label htmlFor="connection-host" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">{isMongo ? (mongoSrv ? 'SRV host name' : 'Hosts') : 'Host'}</label>
                          <input id="connection-host" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder={isMongo ? (mongoSrv ? 'cluster0.example.mongodb.net' : '127.0.0.1 or h1:27017,h2:27017') : '127.0.0.1'} value={host} onChange={(e) => setHost(e.target.value)} />
                        </div>
                        {!(isMongo && mongoSrv) && (
                        <div className="space-y-1.5">
                          <label htmlFor="connection-port" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">{isClickHouse ? 'HTTPS port' : 'Port'}</label>
                          <input id="connection-port" inputMode="numeric" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder={String(defaultConnectionPort(selectedType))} value={port} onChange={(e) => setPort(e.target.value)} />
                        </div>
                        )}
                      </div>
                      {isMongo && !mongoSrv && <p className="-mt-2 text-[11px] text-text-muted">The port applies to hosts listed without one.</p>}

                      {(!isMongo || mongoSignsIn) && (
                      <div className="grid grid-cols-2 gap-3">
                        <div className="space-y-1.5">
                          <label htmlFor="connection-user" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">{isRedis ? 'Username (optional)' : 'User'}</label>
                          <input id="connection-user" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder={isRedis ? 'default' : undefined} value={user} onChange={(e) => setUser(e.target.value)} />
                        </div>
                        <div className="space-y-1.5">
                          <label htmlFor="connection-password" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">{isRedis ? 'Password (optional)' : 'Password'}</label>
                          <input id="connection-password" type="password" autoComplete="new-password" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent"
                            placeholder={passwordPlaceholder({ editing: Boolean(editingId), remembered: previouslyRemembered && rememberCredentials, optional: isRedis })}
                            value={password} onChange={(e) => setPassword(e.target.value)} />
                        </div>
                      </div>
                      )}
                      {isMongo && mongoAuth === 'password' && (
                        <div className="grid grid-cols-2 gap-3">
                          <div className="space-y-1.5">
                            <label htmlFor="mongo-mechanism" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Mechanism</label>
                            <select id="mongo-mechanism" value={mongoMechanism} onChange={(e) => setMongoMechanism(e.target.value)} className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary outline-none">
                              <option value="">Automatic</option>
                              {MONGO_MECHANISMS.map(mechanism => <option key={mechanism} value={mechanism}>{mechanism}</option>)}
                            </select>
                          </div>
                          <div className="space-y-1.5">
                            <label htmlFor="mongo-auth-database" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Auth database</label>
                            <input id="mongo-auth-database" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder="admin" value={mongoAuthDb} onChange={(e) => setMongoAuthDb(e.target.value)} />
                          </div>
                        </div>
                      )}
                      {isMongo && mongoAuth === 'x509' && <p className="text-[11px] text-text-muted">Signs in as the subject of the client certificate. Turn on TLS and choose the PEM file below.</p>}
                      {isMongo && mongoAuth === 'ldap' && <p className="text-[11px] text-text-muted">Signs in on $external. LDAP needs TLS, because it sends the password as plain text.</p>}

                      {isRedis ? (
                        <div className="space-y-1.5">
                          <label htmlFor="connection-database" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Database index</label>
                          <input id="connection-database" inputMode="numeric" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder="0" value={database} onChange={(e) => setDatabase(e.target.value.replace(/\D/g, ''))} />
                          <p className="text-[11px] text-text-muted">The database new tabs open in. Every database stays available in the sidebar.</p>
                        </div>
                      ) : isMongo ? (
                        <>
                          <div className="space-y-1.5">
                            <label htmlFor="connection-database" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Default database (optional)</label>
                            <input id="connection-database" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" value={database} onChange={(e) => setDatabase(e.target.value)} />
                            <p className="text-[11px] text-text-muted">Opens first, and is listed when this user may not list databases.</p>
                          </div>
                          <div className="space-y-1.5">
                            <label htmlFor="mongo-options" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Options</label>
                            <input id="mongo-options" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder="replicaSet=rs0&readPreference=secondaryPreferred" value={mongoOptions} onChange={(e) => setMongoOptions(e.target.value)} />
                            <p className="text-[11px] text-text-muted">Extra connection-string options. Sign-in and TLS have fields of their own.</p>
                          </div>
                          {mongoBlocker && mongoBlocker !== mongoRouteConflict && (
                            <p role="alert" className="text-[11px] text-danger-text bg-red-500/10 border border-red-500/20 p-2 rounded">{mongoBlocker}</p>
                          )}
                        </>
                      ) : (
                        <div className="space-y-1.5">
                          <label htmlFor="connection-database" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Database</label>
                          <input id="connection-database" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder={isClickHouse ? 'default' : isSqlServer ? 'Database name' : 'postgres'} value={database} onChange={(e) => setDatabase(e.target.value)} />
                        </div>
                      )}
                    </>
                  ) : (
                    <div className="space-y-1.5">
                      <label htmlFor="connection-file" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Database File Path</label>
                      <div className="flex gap-2">
                        <input id="connection-file" className="flex-1 bg-sidebar border border-border rounded px-3 py-1.5 text-sm text-text-primary focus:border-accent" placeholder={selectedType === 'DuckDb' ? '/path/to/db.duckdb' : '/path/to/db.sqlite'} value={database} onChange={(e) => setDatabase(e.target.value)} />
                        <button onClick={() => pickFile(setDatabase)} className="px-3 py-1.5 bg-surface-elevated text-xs text-text-primary rounded hover:bg-hover">Open...</button>
                      </div>
                    </div>
                  )}

                  {/* Over SSH Section */}
                  {supportsSsh && (
                    <div className="space-y-3 pt-2">
                      <button 
                        onClick={() => setSshEnabled(!sshEnabled)}
                        aria-expanded={sshEnabled}
                        className={cn(
                          "flex items-center gap-2 text-[11px] font-bold uppercase transition-colors px-3 py-1 rounded-full border",
                          sshEnabled ? "bg-blue-500/10 border-blue-500/50 text-blue-700 dark:text-blue-400" : "bg-transparent border-border text-text-muted hover:text-text-primary"
                        )}
                      >
                        {sshEnabled ? "SSH Enabled" : "Over SSH"}
                      </button>

                      {sshEnabled && (
                        <div className="p-4 bg-background border border-border rounded-md space-y-4 animate-in slide-in-from-top-2">
                          <div className="grid grid-cols-3 gap-3">
                            <div className="col-span-2 space-y-1.5">
                              <label htmlFor="ssh-host" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">SSH Host</label>
                              <input id="ssh-host" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary" value={sshHost} onChange={(e) => { setSshHost(e.target.value); setSshFingerprint(''); setSshCheck(null); setSshCheckError(''); }} />
                            </div>
                            <div className="space-y-1.5">
                              <label htmlFor="ssh-port" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">SSH Port</label>
                              <input id="ssh-port" inputMode="numeric" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary" value={sshPort} onChange={(e) => { setSshPort(e.target.value); setSshFingerprint(''); setSshCheck(null); setSshCheckError(''); }} />
                            </div>
                          </div>
                          <SshHostVerification
                            key={JSON.stringify([editingId, sshHost, sshPort])}
                            host={sshHost.trim()}
                            port={Number(sshPort)}
                            trustedKey={sshFingerprint}
                            check={sshCheck}
                            checking={sshChecking}
                            error={sshCheckError}
                            disabled={Boolean(loading)}
                            onCheck={() => void checkSshHost()}
                            onTrust={(key) => { setSshFingerprint(key); setSshCheck(null); setError(null); }}
                          />
                          <div className="grid grid-cols-2 gap-3">
                            <div className="space-y-1.5">
                              <label htmlFor="ssh-user" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">SSH User</label>
                              <input id="ssh-user" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary" value={sshUser} onChange={(e) => setSshUser(e.target.value)} />
                            </div>
                            <div className="space-y-1.5">
                              <label htmlFor="ssh-auth" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">SSH Auth</label>
                              <select id="ssh-auth" value={sshAuth} onChange={(e) => { setSshAuth(e.target.value as typeof sshAuth); setSshPass(''); }} className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary outline-none">
                                <option value="password">Password</option>
                                <option value="key">Private Key</option>
                                <option value="agent">SSH Agent</option>
                              </select>
                            </div>
                          </div>
                          {sshAuth === 'agent' && (
                            <p className="text-[11px] text-text-secondary">Uses the keys in your running SSH agent. Add one with <code>ssh-add</code>.</p>
                          )}
                          {sshAuth === 'password' && (
                            <div className="space-y-1.5">
                              <label htmlFor="ssh-password" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">SSH Password</label>
                              <input id="ssh-password" type="password" autoComplete="new-password" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary" value={sshPass} onChange={(e) => setSshPass(e.target.value)} />
                            </div>
                          )}
                          {sshAuth === 'key' && (<>
                            <div className="space-y-1.5">
                              <label htmlFor="ssh-key" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Private Key</label>
                              <div className="flex gap-2">
                                <input id="ssh-key" className="flex-1 bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary" value={sshKey} onChange={(e) => setSshKey(e.target.value)} />
                                <button onClick={() => pickFile(setSshKey)} className="px-3 py-1.5 bg-surface-elevated text-xs text-text-primary rounded hover:bg-hover">Key...</button>
                              </div>
                            </div>
                            <div className="space-y-1.5">
                              <label htmlFor="ssh-passphrase" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Key Passphrase</label>
                              <input id="ssh-passphrase" type="password" autoComplete="new-password" placeholder="Only if the key has one" className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary" value={sshPass} onChange={(e) => setSshPass(e.target.value)} />
                            </div>
                          </>)}
                          {isMongo && (
                            <div className="space-y-1.5">
                              <label htmlFor="mongo-route" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Route</label>
                              <select id="mongo-route" value={mongoRoute} onChange={(e) => setMongoRoute(e.target.value as MongoRoute)} aria-describedby="mongo-route-note"
                                className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-xs text-text-primary outline-none">
                                <option value="replicaSet">Replica set (SOCKS5)</option>
                                <option value="direct">Single host (direct)</option>
                              </select>
                              <p id="mongo-route-note" className="text-[11px] text-text-muted">
                                {mongoRoute === 'replicaSet'
                                  ? 'Reaches every server through the SSH server by its own name, follows failover, and allows TLS.'
                                  : 'Forwards one port to the first host. No failover: writes fail if that server is or becomes a secondary. No TLS.'}
                              </p>
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  )}

                  {/* SSL Mode Settings */}
                  {requiresVerifiedTls && <div className="space-y-2 rounded border border-border bg-surface px-3 py-2 text-text-primary">
                    <p className="text-xs font-semibold">Verified TLS required</p>
                    <p className="text-[11px] text-text-secondary">Use the hostname from the server certificate. If it was issued by a private CA, choose that CA's certificate.</p>
                    <label htmlFor="preview-ca" className="text-[11px] font-medium">CA certificate (optional)</label>
                    <div className="flex gap-2">
                      <input id="preview-ca" value={sslCA} onChange={event => setSslCA(event.target.value)} className="min-w-0 flex-1 rounded border border-border bg-background px-3 py-1.5 text-xs" />
                      <button type="button" onClick={() => pickFile(setSslCA)} className="rounded border border-border px-3 py-1.5 text-xs hover:bg-hover">Choose File</button>
                    </div>
                  </div>}
                  {!isLocalFile && !requiresVerifiedTls && (
                    <div className="space-y-3 pt-2">
                      <button 
                        onClick={() => setSslEnabled(!sslEnabled)}
                        aria-expanded={sslEnabled}
                        className={cn(
                          "flex items-center gap-2 text-[11px] font-bold uppercase transition-colors px-3 py-1 rounded-full border",
                          sslEnabled ? "bg-purple-500/10 border-purple-500/50 text-purple-700 dark:text-purple-400" : "bg-transparent border-border text-text-muted hover:text-text-primary"
                        )}
                      >
                        {isRedis || isMongo ? (sslEnabled ? 'TLS on' : 'Use TLS') : sslEnabled ? "SSL Enabled" : "Settings (SSL)"}
                      </button>

                      {redisTlsOverSsh && (
                        <p role="alert" className="text-[11px] text-danger-text bg-red-500/10 border border-red-500/20 p-2 rounded">{REDIS_TLS_OVER_SSH}</p>
                      )}
                      {mongoRouteConflict && (
                        <p role="alert" className="text-[11px] text-danger-text bg-red-500/10 border border-red-500/20 p-2 rounded">{mongoRouteConflict}</p>
                      )}

                      {sslEnabled && (
                        <div className="p-4 bg-background border border-border rounded-md space-y-4 animate-in slide-in-from-top-2">
                          {isRedis || isMongo ? (
                            <p className="text-[11px] text-text-secondary">The server certificate is always checked. Without a CA file, the certificates your system trusts are used.</p>
                          ) : (
                          <div className="space-y-1.5">
                            <label htmlFor="ssl-mode" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">SSL Mode</label>
                            <select id="ssl-mode" value={sslMode} onChange={(e) => setSslMode(e.target.value)} className="w-full bg-sidebar border border-border rounded px-3 py-1.5 text-[11px] text-text-primary outline-none">
                              <option value="disable">Disable</option>
                              <option value="prefer">Preferred</option>
                              <option value="require">Required</option>
                              <option value="verify-ca">Verify-CA</option>
                              <option value="verify-full">Verify-Full</option>
                            </select>
                          </div>
                          )}
                          <div className="grid grid-cols-1 gap-3">
                            <div className="space-y-1.5">
                              <label htmlFor="ssl-ca" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">CA Cert</label>
                              <div className="flex gap-2">
                                <input id="ssl-ca" className="flex-1 bg-sidebar border border-border rounded px-3 py-1.5 text-[11px] text-text-primary" value={sslCA} onChange={(e) => setSslCA(e.target.value)} />
                                <button onClick={() => pickFile(setSslCA)} className="px-3 py-1.5 bg-surface-elevated text-xs text-text-primary rounded hover:bg-hover">CA...</button>
                              </div>
                            </div>
                            <div className={cn('grid gap-3', isMongo ? 'grid-cols-1' : 'grid-cols-2')}>
                              <div className="space-y-1.5">
                                <label htmlFor="ssl-cert" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">{isMongo ? 'Client certificate and key (one PEM file)' : 'Client Cert'}</label>
                                <div className="flex gap-2">
                                  <input id="ssl-cert" className="flex-1 bg-sidebar border border-border rounded px-3 py-1.5 text-[11px] text-text-primary" value={sslCert} onChange={(e) => setSslCert(e.target.value)} />
                                  <button onClick={() => pickFile(setSslCert)} className="px-3 py-1.5 bg-surface-elevated text-xs text-text-primary rounded hover:bg-hover">Cert...</button>
                                </div>
                              </div>
                              {!isMongo && (
                              <div className="space-y-1.5">
                                <label htmlFor="ssl-key" className="text-[10px] font-bold text-text-secondary uppercase tracking-tighter">Client Key</label>
                                <div className="flex gap-2">
                                  <input id="ssl-key" className="flex-1 bg-sidebar border border-border rounded px-3 py-1.5 text-[11px] text-text-primary" value={sslKey} onChange={(e) => setSslKey(e.target.value)} />
                                  <button onClick={() => pickFile(setSslKey)} className="px-3 py-1.5 bg-surface-elevated text-xs text-text-primary rounded hover:bg-hover">Key...</button>
                                </div>
                              </div>
                              )}
                            </div>
                          </div>
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
          )}

          {/* Footer */}
          <div className="p-4 bg-background border-t border-border flex flex-wrap items-center justify-between gap-2">
            {choosingType ? (
              <>
                <button
                  type="button"
                  onClick={() => { setShowImportUrl(true); setStep('details'); setError(null); }}
                  className="px-3 py-2 text-xs text-text-secondary hover:text-text-primary hover:bg-hover rounded transition-colors"
                >
                  Import from URL
                </button>
                <div className="flex items-center gap-3">
                  <Dialog.Close className="px-4 py-2 text-xs text-text-secondary hover:bg-hover rounded transition-colors">Cancel</Dialog.Close>
                  <button type="button" onClick={continueToDetails} disabled={!activeChoice} className="flex items-center gap-2 rounded bg-accent px-5 py-2 text-xs font-semibold text-white hover:bg-accent/90 disabled:opacity-50">
                    Continue <ArrowRight size={14} />
                  </button>
                </div>
              </>
            ) : (
            <>
            <div>
              <button
                onClick={handleTestConnection}
                className="px-4 py-1.5 text-xs text-text-secondary hover:text-text-primary transition-colors flex items-center gap-2"
                disabled={Boolean(loading) || showImportUrl || redisTlsOverSsh || Boolean(mongoBlocker)}
              >
                {loading === 'test' ? <Loader2 size={12} className="animate-spin" /> : null}
                {loading === 'test' ? 'Testing...' : 'Test Connection'}
              </button>
              <span className="block px-4 text-[10px] text-text-muted">Tests only; does not save.</span>
            </div>
            <div className="flex items-center gap-3">
               <Dialog.Close className="px-4 py-1.5 text-xs text-text-secondary hover:bg-hover rounded transition-colors" disabled={Boolean(loading)}>Cancel</Dialog.Close>
               <button 
                onClick={handleConnect}
                disabled={Boolean(loading) || showImportUrl || redisTlsOverSsh || Boolean(mongoBlocker)}
                className="px-6 py-1.5 text-xs bg-accent text-white font-bold rounded hover:bg-accent/90 transition-all shadow-lg flex items-center gap-2"
               >
                 {loading === 'connect' && <Loader2 size={12} className="animate-spin" />}
                 {loading === 'connect' ? 'Connecting...' : editingId ? (canSaveMetadataOnly(savedConnections.find(connection => connection.id === editingId)) ? 'Save Changes' : 'Save & Reconnect') : 'Save & Connect'}
               </button>
            </div>
            </>
            )}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
};
