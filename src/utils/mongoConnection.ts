import rules from '../shared/mongoOptions.json' with { type: 'json' };

/** How a MongoDB connection signs in, as the backend's `MongoSettings` stores it. */
export type MongoAuth = 'none' | 'password' | 'x509' | 'ldap';
export type MongoRoute = 'replicaSet' | 'direct';
export interface MongoSettings {
  srv: boolean;
  auth: MongoAuth;
  /** For a password: empty lets the server choose. */
  mechanism?: string | null;
  /** For a password; `admin` when empty. */
  authDatabase?: string | null;
  route?: MongoRoute;
  options?: string | null;
}

export const MONGO_DEFAULT_PORT = 27017;
export const MONGO_MECHANISMS = ['SCRAM-SHA-256', 'SCRAM-SHA-1'] as const;

/** What the form holds for MongoDB, for its checks. */
export interface MongoForm {
  host: string;
  srv: boolean;
  auth: MongoAuth;
  tls: boolean;
  clientPem: string;
  user: string;
  mechanism: string;
  options: string;
  database: string;
  /** The connection goes through SSH. */
  ssh: boolean;
  route: MongoRoute;
}

/** The backend's rule, in its words: TLS over SSH only where the certificate is checked against the real host name. */
const TLS_OVER_FORWARD = 'TLS over SSH is only possible with the Replica set route: in Single host mode the tunnel ends at localhost, so the certificate cannot be checked.';

const sameName = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
const VALUE_CHARACTERS = [...rules.valueCharacters].join(' ');

/**
 * The backend's check of the Options field, with its wording, so the form can say it before
 * connecting. Both read the lists from `src/shared/mongoOptions.json`.
 */
export function mongoOptionsError(options: string): string | null {
  const text = options.trim().replace(/^\?/, '');
  for (const pair of text.split('&').filter(Boolean)) {
    const equals = pair.indexOf('=');
    if (equals < 0) return `Options must look like key=value&key=value. "${pair}" has no "=".`;
    const key = pair.slice(0, equals);
    const value = pair.slice(equals + 1);
    const refusal = rules.refused.find(rule => rule.names.some(name => sameName(name, key)));
    if (refusal) return `The option ${key} cannot be used here. ${refusal.reason}`;
    if (!rules.allowed.some(name => sameName(name, key))) return `The option ${key} is unknown or not supported by SQLMate.`;
    if (![...value].every(character => /[A-Za-z0-9]/.test(character) || rules.valueCharacters.includes(character))) {
      return `The value of ${key} may hold letters, digits and ${VALUE_CHARACTERS}. Percent-encode other characters.`;
    }
  }
  return null;
}

function hostError(host: string, srv: boolean): string | null {
  const text = host.trim();
  if (srv && /[:,]/.test(text)) return 'An SRV connection takes one host name, without a port.';
  for (const entry of text.split(',').map(part => part.trim())) {
    if (!entry && text) return 'The host list has an empty entry.';
    if (!/^[A-Za-z0-9._:[\]-]*$/.test(entry)) return `Host "${entry}" may hold only letters, digits, '.', '-', '_', ':' and brackets.`;
  }
  return null;
}

/** Problems that last until the user changes something: the form says them at once and will not connect. */
/** What the SSH route cannot do: the direct route forwards one port to localhost. */
export function mongoRouteBlocker(form: MongoForm): string | null {
  if (!form.ssh || form.route !== 'direct') return null;
  if (form.srv) return 'SRV needs the Replica set route over SSH.';
  return form.tls ? TLS_OVER_FORWARD : null;
}

export function mongoFormBlocker(form: MongoForm): string | null {
  const host = hostError(form.host, form.srv);
  if (host) return host;
  const route = mongoRouteBlocker(form);
  if (route) return route;
  if (form.auth === 'ldap' && !form.tls) return 'LDAP sends the password as plain text. Turn on TLS.';
  if (form.auth === 'x509' && !form.tls) return 'X.509 signs in with a client certificate over TLS. Turn on TLS.';
  return mongoOptionsError(form.options);
}

/** Everything the backend checks before connecting, in its words, for when the user connects. */
export function mongoFormError(form: MongoForm): string | null {
  if (!form.host.trim()) return 'Enter a database host.';
  const blocker = mongoFormBlocker(form);
  if (blocker) return blocker;
  const user = form.user.trim();
  if ((form.auth === 'password' || form.auth === 'ldap') && !user) return 'Database user is required';
  if (form.auth === 'none' && user) return 'A user is set but Authentication is None. Choose Username and password, or clear the user.';
  if (form.auth === 'x509' && !form.clientPem.trim()) return 'X.509 needs a client certificate. Choose the PEM file holding the certificate and its key.';
  const database = form.database.trim();
  if (database && /[/\\. "$\0]/.test(database)) return 'A MongoDB database name cannot hold / \\ . " $ or spaces.';
  return null;
}

export interface ParsedMongoUrl {
  /** One host, or a list `h1:27017,h2` as written. */
  host: string;
  /** Only for one host; a list carries its own ports and SRV has none. */
  port?: number;
  username?: string;
  password?: string;
  database?: string;
  tls: boolean;
  caFile?: string;
  clientPem?: string;
  mongo: MongoSettings;
}

export type MongoUrlResult = { ok: true; value: ParsedMongoUrl } | { ok: false; error: string };

const fail = (error: string): MongoUrlResult => ({ ok: false, error });

const decode = (text: string): string | null => {
  try {
    return decodeURIComponent(text);
  } catch {
    return null;
  }
};

/**
 * `mongodb://` and `mongodb+srv://` URLs, as the form's fields. Options with a field of their own
 * move into it; any other option is kept in Options, or refused with the backend's reason, so a
 * paste never drops a setting silently.
 */
export function parseMongoUrl(input: string): MongoUrlResult {
  const text = input.trim();
  const match = /^(mongodb(?:\+srv)?):\/\/([^/?#]*)(\/[^?#]*)?(\?[^#]*)?(#.*)?$/i.exec(text);
  if (!match) return fail('Use a mongodb:// or mongodb+srv:// URL.');
  const [, scheme, authority, path = '', query = '', fragment] = match;
  if (fragment !== undefined) return fail('This URL has a fragment (#...). Remove it.');
  if (/[\s\u0000-\u001f\u007f]/.test(text)) return fail('This URL has a space or control character.');
  const srv = scheme.toLowerCase() === 'mongodb+srv';

  const at = authority.lastIndexOf('@');
  const hosts = authority.slice(at + 1);
  let username: string | undefined;
  let password: string | undefined;
  if (at >= 0) {
    const userinfo = authority.slice(0, at);
    const colon = userinfo.indexOf(':');
    const user = decode(colon >= 0 ? userinfo.slice(0, colon) : userinfo);
    const secret = colon >= 0 ? decode(userinfo.slice(colon + 1)) : undefined;
    if (user === null || secret === null) return fail('The user or password has invalid percent-encoding.');
    username = user || undefined;
    password = secret;
  }

  if (!hosts) return fail('The URL names no host.');
  let host = hosts;
  let port: number | undefined;
  if (srv) {
    if (/[:,]/.test(hosts)) return fail('An SRV connection takes one host name, without a port.');
  } else if (!hosts.includes(',')) {
    const single = /^(\[[^\]]+\]|[^:[\]]+)(?::(\d*))?$/.exec(hosts);
    if (!single) return fail(`Host "${hosts}" is not a host name with an optional port.`);
    host = single[1];
    port = single[2] === undefined ? MONGO_DEFAULT_PORT : Number(single[2]);
    if (!Number.isInteger(port) || port < 1 || port > 65535) return fail(`The port in "${hosts}" must be a number between 1 and 65535.`);
  }

  let database: string | undefined;
  const databasePath = path.replace(/^\//, '');
  if (databasePath) {
    const name = decode(databasePath);
    if (name === null || name.includes('/')) return fail('Use a single database name.');
    database = name;
  }

  let tls: boolean | undefined;
  let caFile: string | undefined;
  let clientPem: string | undefined;
  let mechanism: string | undefined;
  let authSource: string | undefined;
  const kept: string[] = [];
  for (const pair of query.replace(/^\?/, '').split('&').filter(Boolean)) {
    const equals = pair.indexOf('=');
    if (equals < 0) return fail(`Options must look like key=value&key=value. "${pair}" has no "=".`);
    const key = pair.slice(0, equals);
    const value = decode(pair.slice(equals + 1));
    if (value === null) return fail(`The value of ${key} has invalid percent-encoding.`);
    switch (key.toLowerCase()) {
      case 'authsource': authSource = value; continue;
      case 'authmechanism': mechanism = value.toUpperCase(); continue;
      case 'tlscafile': caFile = value; continue;
      case 'tlscertificatekeyfile': clientPem = value; continue;
      case 'tls':
      case 'ssl':
        if (value !== 'true' && value !== 'false') return fail(`${key} must be true or false.`);
        tls = value === 'true';
        continue;
    }
    const problem = mongoOptionsError(pair);
    if (problem) return fail(problem);
    kept.push(pair);
  }
  if (tls === false && (caFile || clientPem)) return fail('tls=false cannot be used with a CA file or client certificate.');

  const mongo: MongoSettings = { srv, auth: 'none', route: 'replicaSet' };
  switch (mechanism) {
    case undefined:
    case 'DEFAULT':
      mongo.auth = username ? 'password' : 'none';
      if (mechanism && !username) return fail('This URL names a sign-in method but no user.');
      break;
    case 'SCRAM-SHA-256':
    case 'SCRAM-SHA-1':
      if (!username) return fail('This URL names a sign-in method but no user.');
      mongo.auth = 'password';
      mongo.mechanism = mechanism;
      break;
    case 'MONGODB-X509': mongo.auth = 'x509'; break;
    case 'PLAIN': mongo.auth = 'ldap'; break;
    default: return fail(`The sign-in method ${mechanism} is not supported yet. SQLMate signs in with a password, X.509 or LDAP.`);
  }
  if (authSource !== undefined) {
    if (mongo.auth === 'x509' || mongo.auth === 'ldap') {
      if (authSource !== '$external') return fail(`X.509 and LDAP sign in on $external, but this URL names authSource=${authSource}.`);
    } else {
      mongo.authDatabase = authSource;
    }
  }
  mongo.options = kept.join('&') || null;

  return {
    ok: true,
    value: {
      host, port,
      // X.509 takes the user from the certificate.
      ...(mongo.auth === 'x509' ? {} : { username, password }),
      database,
      tls: tls ?? (srv || Boolean(caFile || clientPem)),
      ...(caFile ? { caFile } : {}),
      ...(clientPem ? { clientPem } : {}),
      mongo,
    },
  };
}
