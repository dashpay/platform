const path = require('path');
const grpc = require('@grpc/grpc-js');

const loadPackageDefinition = require('../../lib/loadPackageDefinition');

describe('loadPackageDefinition', () => {
  let protoPath;

  beforeEach(() => {
    protoPath = path.join(__dirname, '../../lib/test/fixture/example.proto');
  });

  it('should successfully load package definition', () => {
    const definition = loadPackageDefinition(protoPath, 'org.dash.platform.example.v0');

    expect(definition.Example).to.be.an.instanceOf(Function);
    expect(definition.Example).to.have.a.property('service');
  });

  it('should load all namespaces when none is specified', () => {
    const definition = loadPackageDefinition(protoPath);
    expect(definition.org.dash.platform.example.v0.Example).to.be.an.instanceOf(Function);
  });

  it('should transform the raw definition before constructing client methods', function it() {
    const deserialize = () => ({ value: 42 });
    const transform = this.sinon.spy((definition) => {
      const method = definition['org.dash.platform.example.v0.Example'].callExample;
      method.responseDeserialize = deserialize;
      return definition;
    });
    const Example = loadPackageDefinition(
      protoPath,
      'org.dash.platform.example.v0.Example',
      [],
      transform,
    );
    const stopBeforeTransport = new Error('stop before transport');
    const inspectCall = this.sinon.spy(() => { throw stopBeforeTransport; });
    const client = new Example('unused', grpc.credentials.createInsecure(), {
      channelOverride: { close() {} },
      callInvocationTransformer: inspectCall,
    });
    try {
      expect(() => client.callExample({ value: 1 }, () => {})).to.throw(stopBeforeTransport);
      expect(transform).to.have.been.calledOnce();
      expect(inspectCall).to.have.been.calledOnce();
      expect(inspectCall.firstCall.args[0].methodDefinition.responseDeserialize).to.equal(deserialize);
    } finally {
      client.close();
    }
  });
});
