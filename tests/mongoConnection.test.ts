import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mongoFormBlocker, mongoFormError, mongoOptionsError, mongoRouteBlocker, parseMongoUrl, type MongoForm } from '../src/utils/mongoConnection.ts';

const parsed = (url: string) => {
  const result = parseMongoUrl(url);
  if (!result.ok) throw new Error(`expected ${url} to parse: ${result.error}`);
  return result.value;
};
const refused = (url: string) => {
  const result = parseMongoUrl(url);
  if (result.ok) throw new Error(`expected ${url} to be refused`);
  return result.error;
};

test('a standard URL fills host, port, user, password and default database', () => {
  assert.deepEqual(parsed('mongodb://app:p%40ss@db.example.com:27018/shop'), {
    host: 'db.example.com', port: 27018, username: 'app', password: 'p@ss', database: 'shop', tls: false,
    mongo: { srv: false, auth: 'password', route: 'replicaSet', options: null },
  });
  const bare = parsed('mongodb://db.example.com');
  assert.equal(bare.port, 27017);
  assert.equal(bare.database, undefined);
  assert.equal(bare.mongo.auth, 'none');
  assert.equal(parsed('mongodb://[::1]:27019/').host, '[::1]');
});

test('a host list stays one list and its options are kept in order', () => {
  const list = parsed('mongodb://h1:27017,h2:27018,h3/?replicaSet=rs0&readPreference=secondaryPreferred');
  assert.equal(list.host, 'h1:27017,h2:27018,h3');
  assert.equal(list.port, undefined);
  assert.equal(list.mongo.options, 'replicaSet=rs0&readPreference=secondaryPreferred');
});

test('SRV turns TLS on unless the URL turns it off', () => {
  const srv = parsed('mongodb+srv://u:pw@cluster0.ab1cd.mongodb.net/?retryWrites=true&w=majority&appName=Cluster0');
  assert.equal(srv.host, 'cluster0.ab1cd.mongodb.net');
  assert.equal(srv.port, undefined);
  assert.equal(srv.tls, true);
  assert.equal(srv.mongo.srv, true);
  assert.equal(srv.mongo.options, 'retryWrites=true&w=majority&appName=Cluster0');
  assert.equal(parsed('mongodb+srv://cluster0.example.net/?tls=false').tls, false);
  assert.equal(refused('mongodb+srv://cluster0.example.net:27017/'), 'An SRV connection takes one host name, without a port.');
  assert.equal(refused('mongodb+srv://a.example.net,b.example.net/'), 'An SRV connection takes one host name, without a port.');
});

test('percent-encoded users and passwords are decoded', () => {
  const login = parsed('mongodb://report%20reader:p%3Aw%2Fd%40x@db.example.com/');
  assert.equal(login.username, 'report reader');
  assert.equal(login.password, 'p:w/d@x');
  assert.equal(refused('mongodb://bad%zzuser@db.example.com/'), 'The user or password has invalid percent-encoding.');
});

test('auth source, mechanism and TLS options move into their fields', () => {
  const scram = parsed('mongodb://app:pw@db.example.com/?authSource=reports&authMechanism=SCRAM-SHA-1&ssl=true&tlsCAFile=%2Ftmp%2Fca.pem');
  assert.deepEqual(scram.mongo, { srv: false, auth: 'password', route: 'replicaSet', mechanism: 'SCRAM-SHA-1', authDatabase: 'reports', options: null });
  assert.equal(scram.tls, true);
  assert.equal(scram.caFile, '/tmp/ca.pem');

  const x509 = parsed('mongodb://db.example.com/?authMechanism=MONGODB-X509&tls=true&tlsCertificateKeyFile=%2Ftmp%2Fclient.pem');
  assert.equal(x509.mongo.auth, 'x509');
  assert.equal(x509.clientPem, '/tmp/client.pem');
  assert.equal(x509.tls, true);

  const ldap = parsed('mongodb://alice:pw@db.example.com/?authMechanism=PLAIN&authSource=%24external&tls=true');
  assert.equal(ldap.mongo.auth, 'ldap');
  assert.equal(ldap.mongo.authDatabase, undefined);
  assert.equal(refused('mongodb://alice:pw@db.example.com/?authMechanism=PLAIN&authSource=admin'), 'X.509 and LDAP sign in on $external, but this URL names authSource=admin.');
  assert.equal(refused('mongodb://db.example.com/?tls=false&tlsCAFile=%2Ftmp%2Fca.pem'), 'tls=false cannot be used with a CA file or client certificate.');
  assert.equal(refused('mongodb://db.example.com/?tls=yes'), 'tls must be true or false.');
});

test('unsupported sign-in methods and refused options are named, never dropped', () => {
  assert.equal(refused('mongodb://u@db.example.com/?authMechanism=MONGODB-AWS'), 'The sign-in method MONGODB-AWS is not supported yet. SQLMate signs in with a password, X.509 or LDAP.');
  const reasons: Array<[string, string]> = [
    ['tlsInsecure=true', "SQLMate always checks the server's certificate and host name."],
    ['tlsAllowInvalidCertificates=true', "SQLMate always checks the server's certificate and host name."],
    ['proxyHost=10.0.0.1', 'SQLMate sets the proxy itself when the connection uses SSH.'],
    ['authMechanismProperties=SERVICE_NAME:mongodb', 'The sign-in methods that need it (AWS, OIDC, Kerberos) are not supported yet.'],
    ['tlsCertificateKeyFilePassword=x', 'Encrypted client keys are not supported yet.'],
    ['compressors=zstd', 'Compression is not available in SQLMate.'],
  ];
  for (const [option, reason] of reasons) {
    const name = option.split('=')[0];
    assert.equal(refused(`mongodb://db.example.com/?${option}`), `The option ${name} cannot be used here. ${reason}`, option);
  }
  assert.equal(refused('mongodb://db.example.com/?socketTimeoutMS=100'), 'The option socketTimeoutMS is unknown or not supported by SQLMate.');
  assert.equal(refused('mongodb://u@db.example.com/?appName'), 'Options must look like key=value&key=value. "appName" has no "=".');
});

test('malformed URLs are refused with the reason', () => {
  assert.equal(refused('mongodb://db.example.com/app#secret'), 'This URL has a fragment (#...). Remove it.');
  assert.equal(refused('postgres://db.example.com/app'), 'Use a mongodb:// or mongodb+srv:// URL.');
  assert.equal(refused('mongodb:///app'), 'The URL names no host.');
  assert.equal(refused('mongodb://db.example.com/a/b'), 'Use a single database name.');
  assert.equal(refused('mongodb://db.example.com:0/'), 'The port in "db.example.com:0" must be a number between 1 and 65535.');
  assert.equal(refused('mongodb://u@db.example.com/?authMechanism=SCRAM-SHA-256&w=1 2'), 'This URL has a space or control character.');
  assert.equal(refused('mongodb://db.example.com/?authMechanism=SCRAM-SHA-256'), 'This URL names a sign-in method but no user.');
});

const form = (changes: Partial<MongoForm> = {}): MongoForm => ({
  host: 'db.example.com', srv: false, auth: 'password', tls: false, clientPem: '', user: 'app',
  mechanism: '', options: '', database: '', ssh: false, route: 'replicaSet', ...changes,
});

test('the options check gives the backend wording', () => {
  assert.equal(mongoOptionsError(''), null);
  assert.equal(mongoOptionsError('?replicaSet=rs0&readPreferenceTags=dc:ny,rack:1&readPreferenceTags='), null);
  assert.equal(mongoOptionsError('TLSINSECURE=true'), "The option TLSINSECURE cannot be used here. SQLMate always checks the server's certificate and host name.");
  assert.equal(mongoOptionsError('authSource=admin'), 'The option authSource cannot be used here. Set it in the Auth database field.');
  assert.equal(mongoOptionsError('appName=a#b'), 'The value of appName may hold letters, digits and . _ ~ : , % -. Percent-encode other characters.');
});

test('conflicts that would be refused block the form while they last', () => {
  assert.equal(mongoFormBlocker(form()), null);
  assert.equal(mongoFormBlocker(form({ auth: 'ldap' })), 'LDAP sends the password as plain text. Turn on TLS.');
  assert.equal(mongoFormBlocker(form({ auth: 'x509', user: '' })), 'X.509 signs in with a client certificate over TLS. Turn on TLS.');
  assert.equal(mongoFormBlocker(form({ srv: true, host: 'cluster0.example.net:27017' })), 'An SRV connection takes one host name, without a port.');
  assert.equal(mongoFormBlocker(form({ host: 'evil/?tlsInsecure=true' })), 'Host "evil/?tlsInsecure=true" may hold only letters, digits, \'.\', \'-\', \'_\', \':\' and brackets.');
  assert.equal(mongoFormBlocker(form({ options: 'proxyHost=x' })), 'The option proxyHost cannot be used here. SQLMate sets the proxy itself when the connection uses SSH.');
});

test('over SSH the route decides whether TLS and SRV are possible', () => {
  const tls = 'TLS over SSH is only possible with the Replica set route: in Single host mode the tunnel ends at localhost, so the certificate cannot be checked.';
  assert.equal(mongoFormBlocker(form({ ssh: true, tls: true })), null);
  assert.equal(mongoFormBlocker(form({ ssh: true, srv: true, host: 'cluster0.example.net' })), null);
  assert.equal(mongoFormBlocker(form({ ssh: true, route: 'direct' })), null);
  assert.equal(mongoFormBlocker(form({ ssh: true, route: 'direct', tls: true })), tls);
  assert.equal(mongoRouteBlocker(form({ ssh: true, route: 'direct', tls: true })), tls);
  assert.equal(mongoFormBlocker(form({ ssh: true, route: 'direct', srv: true, host: 'cluster0.example.net' })), 'SRV needs the Replica set route over SSH.');
  // Without SSH the route is not used.
  assert.equal(mongoFormBlocker(form({ route: 'direct', tls: true })), null);
  assert.equal(mongoRouteBlocker(form({ tls: true })), null);
});

test('missing fields are reported when the user connects', () => {
  assert.equal(mongoFormError(form()), null);
  assert.equal(mongoFormError(form({ host: ' ' })), 'Enter a database host.');
  assert.equal(mongoFormError(form({ user: ' ' })), 'Database user is required');
  assert.equal(mongoFormError(form({ auth: 'none', user: 'app' })), 'A user is set but Authentication is None. Choose Username and password, or clear the user.');
  assert.equal(mongoFormError(form({ auth: 'x509', user: '', tls: true })), 'X.509 needs a client certificate. Choose the PEM file holding the certificate and its key.');
  assert.equal(mongoFormError(form({ auth: 'x509', user: '', tls: true, clientPem: '/tmp/client.pem' })), null);
  assert.equal(mongoFormError(form({ database: 'bad.name' })), 'A MongoDB database name cannot hold / \\ . " $ or spaces.');
  assert.equal(mongoFormError(form({ host: 'h1,,h2' })), 'The host list has an empty entry.');
});
