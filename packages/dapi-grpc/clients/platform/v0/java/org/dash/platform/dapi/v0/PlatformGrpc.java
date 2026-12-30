package org.dash.platform.dapi.v0;

import static io.grpc.MethodDescriptor.generateFullMethodName;

/**
 */
@javax.annotation.Generated(
    value = "by gRPC proto compiler (version 1.42.1)",
    comments = "Source: platform.proto")
@io.grpc.stub.annotations.GrpcGenerated
public final class PlatformGrpc {

  private PlatformGrpc() {}

  public static final String SERVICE_NAME = "org.dash.platform.dapi.v0.Platform";

  // Static method descriptors that strictly reflect the proto.
  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse> getBroadcastStateTransitionMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "broadcastStateTransition",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse> getBroadcastStateTransitionMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest, org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse> getBroadcastStateTransitionMethod;
    if ((getBroadcastStateTransitionMethod = PlatformGrpc.getBroadcastStateTransitionMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getBroadcastStateTransitionMethod = PlatformGrpc.getBroadcastStateTransitionMethod) == null) {
          PlatformGrpc.getBroadcastStateTransitionMethod = getBroadcastStateTransitionMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest, org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "broadcastStateTransition"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("broadcastStateTransition"))
              .build();
        }
      }
    }
    return getBroadcastStateTransitionMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse> getGetIdentityMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentity",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse> getGetIdentityMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse> getGetIdentityMethod;
    if ((getGetIdentityMethod = PlatformGrpc.getGetIdentityMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityMethod = PlatformGrpc.getGetIdentityMethod) == null) {
          PlatformGrpc.getGetIdentityMethod = getGetIdentityMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentity"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentity"))
              .build();
        }
      }
    }
    return getGetIdentityMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse> getGetIdentityKeysMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityKeys",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse> getGetIdentityKeysMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse> getGetIdentityKeysMethod;
    if ((getGetIdentityKeysMethod = PlatformGrpc.getGetIdentityKeysMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityKeysMethod = PlatformGrpc.getGetIdentityKeysMethod) == null) {
          PlatformGrpc.getGetIdentityKeysMethod = getGetIdentityKeysMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityKeys"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityKeys"))
              .build();
        }
      }
    }
    return getGetIdentityKeysMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse> getGetIdentitiesContractKeysMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentitiesContractKeys",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse> getGetIdentitiesContractKeysMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse> getGetIdentitiesContractKeysMethod;
    if ((getGetIdentitiesContractKeysMethod = PlatformGrpc.getGetIdentitiesContractKeysMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentitiesContractKeysMethod = PlatformGrpc.getGetIdentitiesContractKeysMethod) == null) {
          PlatformGrpc.getGetIdentitiesContractKeysMethod = getGetIdentitiesContractKeysMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentitiesContractKeys"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentitiesContractKeys"))
              .build();
        }
      }
    }
    return getGetIdentitiesContractKeysMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse> getGetIdentityNonceMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityNonce",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse> getGetIdentityNonceMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse> getGetIdentityNonceMethod;
    if ((getGetIdentityNonceMethod = PlatformGrpc.getGetIdentityNonceMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityNonceMethod = PlatformGrpc.getGetIdentityNonceMethod) == null) {
          PlatformGrpc.getGetIdentityNonceMethod = getGetIdentityNonceMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityNonce"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityNonce"))
              .build();
        }
      }
    }
    return getGetIdentityNonceMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse> getGetIdentityContractNonceMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityContractNonce",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse> getGetIdentityContractNonceMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse> getGetIdentityContractNonceMethod;
    if ((getGetIdentityContractNonceMethod = PlatformGrpc.getGetIdentityContractNonceMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityContractNonceMethod = PlatformGrpc.getGetIdentityContractNonceMethod) == null) {
          PlatformGrpc.getGetIdentityContractNonceMethod = getGetIdentityContractNonceMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityContractNonce"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityContractNonce"))
              .build();
        }
      }
    }
    return getGetIdentityContractNonceMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse> getGetIdentityKeysRemainingBudgetsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityKeysRemainingBudgets",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse> getGetIdentityKeysRemainingBudgetsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse> getGetIdentityKeysRemainingBudgetsMethod;
    if ((getGetIdentityKeysRemainingBudgetsMethod = PlatformGrpc.getGetIdentityKeysRemainingBudgetsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityKeysRemainingBudgetsMethod = PlatformGrpc.getGetIdentityKeysRemainingBudgetsMethod) == null) {
          PlatformGrpc.getGetIdentityKeysRemainingBudgetsMethod = getGetIdentityKeysRemainingBudgetsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityKeysRemainingBudgets"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityKeysRemainingBudgets"))
              .build();
        }
      }
    }
    return getGetIdentityKeysRemainingBudgetsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse> getGetIdentityBalanceMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityBalance",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse> getGetIdentityBalanceMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse> getGetIdentityBalanceMethod;
    if ((getGetIdentityBalanceMethod = PlatformGrpc.getGetIdentityBalanceMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityBalanceMethod = PlatformGrpc.getGetIdentityBalanceMethod) == null) {
          PlatformGrpc.getGetIdentityBalanceMethod = getGetIdentityBalanceMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityBalance"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityBalance"))
              .build();
        }
      }
    }
    return getGetIdentityBalanceMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse> getGetIdentitiesBalancesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentitiesBalances",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse> getGetIdentitiesBalancesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse> getGetIdentitiesBalancesMethod;
    if ((getGetIdentitiesBalancesMethod = PlatformGrpc.getGetIdentitiesBalancesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentitiesBalancesMethod = PlatformGrpc.getGetIdentitiesBalancesMethod) == null) {
          PlatformGrpc.getGetIdentitiesBalancesMethod = getGetIdentitiesBalancesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentitiesBalances"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentitiesBalances"))
              .build();
        }
      }
    }
    return getGetIdentitiesBalancesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse> getGetIdentityBalanceAndRevisionMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityBalanceAndRevision",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse> getGetIdentityBalanceAndRevisionMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse> getGetIdentityBalanceAndRevisionMethod;
    if ((getGetIdentityBalanceAndRevisionMethod = PlatformGrpc.getGetIdentityBalanceAndRevisionMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityBalanceAndRevisionMethod = PlatformGrpc.getGetIdentityBalanceAndRevisionMethod) == null) {
          PlatformGrpc.getGetIdentityBalanceAndRevisionMethod = getGetIdentityBalanceAndRevisionMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityBalanceAndRevision"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityBalanceAndRevision"))
              .build();
        }
      }
    }
    return getGetIdentityBalanceAndRevisionMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getGetEvonodesProposedEpochBlocksByIdsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getEvonodesProposedEpochBlocksByIds",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getGetEvonodesProposedEpochBlocksByIdsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getGetEvonodesProposedEpochBlocksByIdsMethod;
    if ((getGetEvonodesProposedEpochBlocksByIdsMethod = PlatformGrpc.getGetEvonodesProposedEpochBlocksByIdsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetEvonodesProposedEpochBlocksByIdsMethod = PlatformGrpc.getGetEvonodesProposedEpochBlocksByIdsMethod) == null) {
          PlatformGrpc.getGetEvonodesProposedEpochBlocksByIdsMethod = getGetEvonodesProposedEpochBlocksByIdsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getEvonodesProposedEpochBlocksByIds"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getEvonodesProposedEpochBlocksByIds"))
              .build();
        }
      }
    }
    return getGetEvonodesProposedEpochBlocksByIdsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getGetEvonodesProposedEpochBlocksByRangeMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getEvonodesProposedEpochBlocksByRange",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getGetEvonodesProposedEpochBlocksByRangeMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getGetEvonodesProposedEpochBlocksByRangeMethod;
    if ((getGetEvonodesProposedEpochBlocksByRangeMethod = PlatformGrpc.getGetEvonodesProposedEpochBlocksByRangeMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetEvonodesProposedEpochBlocksByRangeMethod = PlatformGrpc.getGetEvonodesProposedEpochBlocksByRangeMethod) == null) {
          PlatformGrpc.getGetEvonodesProposedEpochBlocksByRangeMethod = getGetEvonodesProposedEpochBlocksByRangeMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getEvonodesProposedEpochBlocksByRange"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getEvonodesProposedEpochBlocksByRange"))
              .build();
        }
      }
    }
    return getGetEvonodesProposedEpochBlocksByRangeMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse> getGetDataContractMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDataContract",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse> getGetDataContractMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse> getGetDataContractMethod;
    if ((getGetDataContractMethod = PlatformGrpc.getGetDataContractMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDataContractMethod = PlatformGrpc.getGetDataContractMethod) == null) {
          PlatformGrpc.getGetDataContractMethod = getGetDataContractMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDataContract"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDataContract"))
              .build();
        }
      }
    }
    return getGetDataContractMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse> getGetDataContractHistoryMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDataContractHistory",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse> getGetDataContractHistoryMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse> getGetDataContractHistoryMethod;
    if ((getGetDataContractHistoryMethod = PlatformGrpc.getGetDataContractHistoryMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDataContractHistoryMethod = PlatformGrpc.getGetDataContractHistoryMethod) == null) {
          PlatformGrpc.getGetDataContractHistoryMethod = getGetDataContractHistoryMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDataContractHistory"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDataContractHistory"))
              .build();
        }
      }
    }
    return getGetDataContractHistoryMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse> getGetDataContractsLatestVersionsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDataContractsLatestVersions",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse> getGetDataContractsLatestVersionsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse> getGetDataContractsLatestVersionsMethod;
    if ((getGetDataContractsLatestVersionsMethod = PlatformGrpc.getGetDataContractsLatestVersionsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDataContractsLatestVersionsMethod = PlatformGrpc.getGetDataContractsLatestVersionsMethod) == null) {
          PlatformGrpc.getGetDataContractsLatestVersionsMethod = getGetDataContractsLatestVersionsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDataContractsLatestVersions"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDataContractsLatestVersions"))
              .build();
        }
      }
    }
    return getGetDataContractsLatestVersionsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse> getGetAssetLockOutpointInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getAssetLockOutpointInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse> getGetAssetLockOutpointInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse> getGetAssetLockOutpointInfoMethod;
    if ((getGetAssetLockOutpointInfoMethod = PlatformGrpc.getGetAssetLockOutpointInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetAssetLockOutpointInfoMethod = PlatformGrpc.getGetAssetLockOutpointInfoMethod) == null) {
          PlatformGrpc.getGetAssetLockOutpointInfoMethod = getGetAssetLockOutpointInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getAssetLockOutpointInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getAssetLockOutpointInfo"))
              .build();
        }
      }
    }
    return getGetAssetLockOutpointInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getGetDataContractsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDataContracts",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getGetDataContractsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getGetDataContractsMethod;
    if ((getGetDataContractsMethod = PlatformGrpc.getGetDataContractsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDataContractsMethod = PlatformGrpc.getGetDataContractsMethod) == null) {
          PlatformGrpc.getGetDataContractsMethod = getGetDataContractsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDataContracts"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDataContracts"))
              .build();
        }
      }
    }
    return getGetDataContractsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getGetDataContractsByRangeMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDataContractsByRange",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getGetDataContractsByRangeMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getGetDataContractsByRangeMethod;
    if ((getGetDataContractsByRangeMethod = PlatformGrpc.getGetDataContractsByRangeMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDataContractsByRangeMethod = PlatformGrpc.getGetDataContractsByRangeMethod) == null) {
          PlatformGrpc.getGetDataContractsByRangeMethod = getGetDataContractsByRangeMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDataContractsByRange"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDataContractsByRange"))
              .build();
        }
      }
    }
    return getGetDataContractsByRangeMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse> getGetContractGroupInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractGroupInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse> getGetContractGroupInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse> getGetContractGroupInfoMethod;
    if ((getGetContractGroupInfoMethod = PlatformGrpc.getGetContractGroupInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractGroupInfoMethod = PlatformGrpc.getGetContractGroupInfoMethod) == null) {
          PlatformGrpc.getGetContractGroupInfoMethod = getGetContractGroupInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractGroupInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractGroupInfo"))
              .build();
        }
      }
    }
    return getGetContractGroupInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse> getGetContractGroupMembersMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractGroupMembers",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse> getGetContractGroupMembersMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse> getGetContractGroupMembersMethod;
    if ((getGetContractGroupMembersMethod = PlatformGrpc.getGetContractGroupMembersMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractGroupMembersMethod = PlatformGrpc.getGetContractGroupMembersMethod) == null) {
          PlatformGrpc.getGetContractGroupMembersMethod = getGetContractGroupMembersMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractGroupMembers"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractGroupMembers"))
              .build();
        }
      }
    }
    return getGetContractGroupMembersMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse> getGetContractGroupsForContractMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractGroupsForContract",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse> getGetContractGroupsForContractMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse> getGetContractGroupsForContractMethod;
    if ((getGetContractGroupsForContractMethod = PlatformGrpc.getGetContractGroupsForContractMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractGroupsForContractMethod = PlatformGrpc.getGetContractGroupsForContractMethod) == null) {
          PlatformGrpc.getGetContractGroupsForContractMethod = getGetContractGroupsForContractMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractGroupsForContract"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractGroupsForContract"))
              .build();
        }
      }
    }
    return getGetContractGroupsForContractMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse> getGetContractModerationStatusMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractModerationStatus",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse> getGetContractModerationStatusMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse> getGetContractModerationStatusMethod;
    if ((getGetContractModerationStatusMethod = PlatformGrpc.getGetContractModerationStatusMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractModerationStatusMethod = PlatformGrpc.getGetContractModerationStatusMethod) == null) {
          PlatformGrpc.getGetContractModerationStatusMethod = getGetContractModerationStatusMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractModerationStatus"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractModerationStatus"))
              .build();
        }
      }
    }
    return getGetContractModerationStatusMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse> getGetContractModerationEntriesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractModerationEntries",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse> getGetContractModerationEntriesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse> getGetContractModerationEntriesMethod;
    if ((getGetContractModerationEntriesMethod = PlatformGrpc.getGetContractModerationEntriesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractModerationEntriesMethod = PlatformGrpc.getGetContractModerationEntriesMethod) == null) {
          PlatformGrpc.getGetContractModerationEntriesMethod = getGetContractModerationEntriesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractModerationEntries"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractModerationEntries"))
              .build();
        }
      }
    }
    return getGetContractModerationEntriesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse> getGetContractDocumentRemovalsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractDocumentRemovals",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse> getGetContractDocumentRemovalsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse> getGetContractDocumentRemovalsMethod;
    if ((getGetContractDocumentRemovalsMethod = PlatformGrpc.getGetContractDocumentRemovalsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractDocumentRemovalsMethod = PlatformGrpc.getGetContractDocumentRemovalsMethod) == null) {
          PlatformGrpc.getGetContractDocumentRemovalsMethod = getGetContractDocumentRemovalsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractDocumentRemovals"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractDocumentRemovals"))
              .build();
        }
      }
    }
    return getGetContractDocumentRemovalsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse> getGetContractTeamActionsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractTeamActions",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse> getGetContractTeamActionsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse> getGetContractTeamActionsMethod;
    if ((getGetContractTeamActionsMethod = PlatformGrpc.getGetContractTeamActionsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractTeamActionsMethod = PlatformGrpc.getGetContractTeamActionsMethod) == null) {
          PlatformGrpc.getGetContractTeamActionsMethod = getGetContractTeamActionsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractTeamActions"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractTeamActions"))
              .build();
        }
      }
    }
    return getGetContractTeamActionsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse> getGetContractTeamActionSignersMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractTeamActionSigners",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse> getGetContractTeamActionSignersMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse> getGetContractTeamActionSignersMethod;
    if ((getGetContractTeamActionSignersMethod = PlatformGrpc.getGetContractTeamActionSignersMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractTeamActionSignersMethod = PlatformGrpc.getGetContractTeamActionSignersMethod) == null) {
          PlatformGrpc.getGetContractTeamActionSignersMethod = getGetContractTeamActionSignersMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractTeamActionSigners"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractTeamActionSigners"))
              .build();
        }
      }
    }
    return getGetContractTeamActionSignersMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse> getGetContractModerationActionCountsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractModerationActionCounts",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse> getGetContractModerationActionCountsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse> getGetContractModerationActionCountsMethod;
    if ((getGetContractModerationActionCountsMethod = PlatformGrpc.getGetContractModerationActionCountsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractModerationActionCountsMethod = PlatformGrpc.getGetContractModerationActionCountsMethod) == null) {
          PlatformGrpc.getGetContractModerationActionCountsMethod = getGetContractModerationActionCountsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractModerationActionCounts"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractModerationActionCounts"))
              .build();
        }
      }
    }
    return getGetContractModerationActionCountsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse> getGetContractFeePotsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractFeePots",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse> getGetContractFeePotsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse> getGetContractFeePotsMethod;
    if ((getGetContractFeePotsMethod = PlatformGrpc.getGetContractFeePotsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractFeePotsMethod = PlatformGrpc.getGetContractFeePotsMethod) == null) {
          PlatformGrpc.getGetContractFeePotsMethod = getGetContractFeePotsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractFeePots"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractFeePots"))
              .build();
        }
      }
    }
    return getGetContractFeePotsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse> getGetContractFeeShareHoldingMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractFeeShareHolding",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse> getGetContractFeeShareHoldingMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse> getGetContractFeeShareHoldingMethod;
    if ((getGetContractFeeShareHoldingMethod = PlatformGrpc.getGetContractFeeShareHoldingMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractFeeShareHoldingMethod = PlatformGrpc.getGetContractFeeShareHoldingMethod) == null) {
          PlatformGrpc.getGetContractFeeShareHoldingMethod = getGetContractFeeShareHoldingMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractFeeShareHolding"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractFeeShareHolding"))
              .build();
        }
      }
    }
    return getGetContractFeeShareHoldingMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse> getGetContractFeeShareHoldersMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractFeeShareHolders",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse> getGetContractFeeShareHoldersMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse> getGetContractFeeShareHoldersMethod;
    if ((getGetContractFeeShareHoldersMethod = PlatformGrpc.getGetContractFeeShareHoldersMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractFeeShareHoldersMethod = PlatformGrpc.getGetContractFeeShareHoldersMethod) == null) {
          PlatformGrpc.getGetContractFeeShareHoldersMethod = getGetContractFeeShareHoldersMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractFeeShareHolders"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractFeeShareHolders"))
              .build();
        }
      }
    }
    return getGetContractFeeShareHoldersMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse> getGetContractFeeShareOffersMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractFeeShareOffers",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse> getGetContractFeeShareOffersMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse> getGetContractFeeShareOffersMethod;
    if ((getGetContractFeeShareOffersMethod = PlatformGrpc.getGetContractFeeShareOffersMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractFeeShareOffersMethod = PlatformGrpc.getGetContractFeeShareOffersMethod) == null) {
          PlatformGrpc.getGetContractFeeShareOffersMethod = getGetContractFeeShareOffersMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractFeeShareOffers"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractFeeShareOffers"))
              .build();
        }
      }
    }
    return getGetContractFeeShareOffersMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse> getGetDocumentHistoryMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDocumentHistory",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse> getGetDocumentHistoryMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse> getGetDocumentHistoryMethod;
    if ((getGetDocumentHistoryMethod = PlatformGrpc.getGetDocumentHistoryMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDocumentHistoryMethod = PlatformGrpc.getGetDocumentHistoryMethod) == null) {
          PlatformGrpc.getGetDocumentHistoryMethod = getGetDocumentHistoryMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDocumentHistory"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDocumentHistory"))
              .build();
        }
      }
    }
    return getGetDocumentHistoryMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse> getGetDocumentsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getDocuments",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse> getGetDocumentsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse> getGetDocumentsMethod;
    if ((getGetDocumentsMethod = PlatformGrpc.getGetDocumentsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetDocumentsMethod = PlatformGrpc.getGetDocumentsMethod) == null) {
          PlatformGrpc.getGetDocumentsMethod = getGetDocumentsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getDocuments"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getDocuments"))
              .build();
        }
      }
    }
    return getGetDocumentsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse> getGetIdentityByPublicKeyHashMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityByPublicKeyHash",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse> getGetIdentityByPublicKeyHashMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse> getGetIdentityByPublicKeyHashMethod;
    if ((getGetIdentityByPublicKeyHashMethod = PlatformGrpc.getGetIdentityByPublicKeyHashMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityByPublicKeyHashMethod = PlatformGrpc.getGetIdentityByPublicKeyHashMethod) == null) {
          PlatformGrpc.getGetIdentityByPublicKeyHashMethod = getGetIdentityByPublicKeyHashMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityByPublicKeyHash"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityByPublicKeyHash"))
              .build();
        }
      }
    }
    return getGetIdentityByPublicKeyHashMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse> getGetIdentityByNonUniquePublicKeyHashMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityByNonUniquePublicKeyHash",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse> getGetIdentityByNonUniquePublicKeyHashMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse> getGetIdentityByNonUniquePublicKeyHashMethod;
    if ((getGetIdentityByNonUniquePublicKeyHashMethod = PlatformGrpc.getGetIdentityByNonUniquePublicKeyHashMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityByNonUniquePublicKeyHashMethod = PlatformGrpc.getGetIdentityByNonUniquePublicKeyHashMethod) == null) {
          PlatformGrpc.getGetIdentityByNonUniquePublicKeyHashMethod = getGetIdentityByNonUniquePublicKeyHashMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityByNonUniquePublicKeyHash"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityByNonUniquePublicKeyHash"))
              .build();
        }
      }
    }
    return getGetIdentityByNonUniquePublicKeyHashMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse> getWaitForStateTransitionResultMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "waitForStateTransitionResult",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse> getWaitForStateTransitionResultMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest, org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse> getWaitForStateTransitionResultMethod;
    if ((getWaitForStateTransitionResultMethod = PlatformGrpc.getWaitForStateTransitionResultMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getWaitForStateTransitionResultMethod = PlatformGrpc.getWaitForStateTransitionResultMethod) == null) {
          PlatformGrpc.getWaitForStateTransitionResultMethod = getWaitForStateTransitionResultMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest, org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "waitForStateTransitionResult"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("waitForStateTransitionResult"))
              .build();
        }
      }
    }
    return getWaitForStateTransitionResultMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse> getGetRecentStateTransitionStatusMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getRecentStateTransitionStatus",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse> getGetRecentStateTransitionStatusMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse> getGetRecentStateTransitionStatusMethod;
    if ((getGetRecentStateTransitionStatusMethod = PlatformGrpc.getGetRecentStateTransitionStatusMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetRecentStateTransitionStatusMethod = PlatformGrpc.getGetRecentStateTransitionStatusMethod) == null) {
          PlatformGrpc.getGetRecentStateTransitionStatusMethod = getGetRecentStateTransitionStatusMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getRecentStateTransitionStatus"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getRecentStateTransitionStatus"))
              .build();
        }
      }
    }
    return getGetRecentStateTransitionStatusMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse> getGetConsensusParamsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getConsensusParams",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse> getGetConsensusParamsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse> getGetConsensusParamsMethod;
    if ((getGetConsensusParamsMethod = PlatformGrpc.getGetConsensusParamsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetConsensusParamsMethod = PlatformGrpc.getGetConsensusParamsMethod) == null) {
          PlatformGrpc.getGetConsensusParamsMethod = getGetConsensusParamsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getConsensusParams"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getConsensusParams"))
              .build();
        }
      }
    }
    return getGetConsensusParamsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse> getGetProtocolVersionUpgradeStateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getProtocolVersionUpgradeState",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse> getGetProtocolVersionUpgradeStateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse> getGetProtocolVersionUpgradeStateMethod;
    if ((getGetProtocolVersionUpgradeStateMethod = PlatformGrpc.getGetProtocolVersionUpgradeStateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetProtocolVersionUpgradeStateMethod = PlatformGrpc.getGetProtocolVersionUpgradeStateMethod) == null) {
          PlatformGrpc.getGetProtocolVersionUpgradeStateMethod = getGetProtocolVersionUpgradeStateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getProtocolVersionUpgradeState"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getProtocolVersionUpgradeState"))
              .build();
        }
      }
    }
    return getGetProtocolVersionUpgradeStateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse> getGetProtocolVersionUpgradeVoteStatusMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getProtocolVersionUpgradeVoteStatus",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse> getGetProtocolVersionUpgradeVoteStatusMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse> getGetProtocolVersionUpgradeVoteStatusMethod;
    if ((getGetProtocolVersionUpgradeVoteStatusMethod = PlatformGrpc.getGetProtocolVersionUpgradeVoteStatusMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetProtocolVersionUpgradeVoteStatusMethod = PlatformGrpc.getGetProtocolVersionUpgradeVoteStatusMethod) == null) {
          PlatformGrpc.getGetProtocolVersionUpgradeVoteStatusMethod = getGetProtocolVersionUpgradeVoteStatusMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getProtocolVersionUpgradeVoteStatus"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getProtocolVersionUpgradeVoteStatus"))
              .build();
        }
      }
    }
    return getGetProtocolVersionUpgradeVoteStatusMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse> getGetEpochsInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getEpochsInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse> getGetEpochsInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse> getGetEpochsInfoMethod;
    if ((getGetEpochsInfoMethod = PlatformGrpc.getGetEpochsInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetEpochsInfoMethod = PlatformGrpc.getGetEpochsInfoMethod) == null) {
          PlatformGrpc.getGetEpochsInfoMethod = getGetEpochsInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getEpochsInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getEpochsInfo"))
              .build();
        }
      }
    }
    return getGetEpochsInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse> getGetFinalizedEpochInfosMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getFinalizedEpochInfos",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse> getGetFinalizedEpochInfosMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse> getGetFinalizedEpochInfosMethod;
    if ((getGetFinalizedEpochInfosMethod = PlatformGrpc.getGetFinalizedEpochInfosMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetFinalizedEpochInfosMethod = PlatformGrpc.getGetFinalizedEpochInfosMethod) == null) {
          PlatformGrpc.getGetFinalizedEpochInfosMethod = getGetFinalizedEpochInfosMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getFinalizedEpochInfos"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getFinalizedEpochInfos"))
              .build();
        }
      }
    }
    return getGetFinalizedEpochInfosMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse> getGetContestedResourcesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContestedResources",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse> getGetContestedResourcesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse> getGetContestedResourcesMethod;
    if ((getGetContestedResourcesMethod = PlatformGrpc.getGetContestedResourcesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContestedResourcesMethod = PlatformGrpc.getGetContestedResourcesMethod) == null) {
          PlatformGrpc.getGetContestedResourcesMethod = getGetContestedResourcesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContestedResources"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContestedResources"))
              .build();
        }
      }
    }
    return getGetContestedResourcesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse> getGetContestedResourceVoteStateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContestedResourceVoteState",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse> getGetContestedResourceVoteStateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse> getGetContestedResourceVoteStateMethod;
    if ((getGetContestedResourceVoteStateMethod = PlatformGrpc.getGetContestedResourceVoteStateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContestedResourceVoteStateMethod = PlatformGrpc.getGetContestedResourceVoteStateMethod) == null) {
          PlatformGrpc.getGetContestedResourceVoteStateMethod = getGetContestedResourceVoteStateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContestedResourceVoteState"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContestedResourceVoteState"))
              .build();
        }
      }
    }
    return getGetContestedResourceVoteStateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse> getGetContestedResourceVotersForIdentityMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContestedResourceVotersForIdentity",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse> getGetContestedResourceVotersForIdentityMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse> getGetContestedResourceVotersForIdentityMethod;
    if ((getGetContestedResourceVotersForIdentityMethod = PlatformGrpc.getGetContestedResourceVotersForIdentityMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContestedResourceVotersForIdentityMethod = PlatformGrpc.getGetContestedResourceVotersForIdentityMethod) == null) {
          PlatformGrpc.getGetContestedResourceVotersForIdentityMethod = getGetContestedResourceVotersForIdentityMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContestedResourceVotersForIdentity"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContestedResourceVotersForIdentity"))
              .build();
        }
      }
    }
    return getGetContestedResourceVotersForIdentityMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse> getGetContestedResourceIdentityVotesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContestedResourceIdentityVotes",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse> getGetContestedResourceIdentityVotesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse> getGetContestedResourceIdentityVotesMethod;
    if ((getGetContestedResourceIdentityVotesMethod = PlatformGrpc.getGetContestedResourceIdentityVotesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContestedResourceIdentityVotesMethod = PlatformGrpc.getGetContestedResourceIdentityVotesMethod) == null) {
          PlatformGrpc.getGetContestedResourceIdentityVotesMethod = getGetContestedResourceIdentityVotesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContestedResourceIdentityVotes"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContestedResourceIdentityVotes"))
              .build();
        }
      }
    }
    return getGetContestedResourceIdentityVotesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse> getGetVotePollsByEndDateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getVotePollsByEndDate",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse> getGetVotePollsByEndDateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse> getGetVotePollsByEndDateMethod;
    if ((getGetVotePollsByEndDateMethod = PlatformGrpc.getGetVotePollsByEndDateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetVotePollsByEndDateMethod = PlatformGrpc.getGetVotePollsByEndDateMethod) == null) {
          PlatformGrpc.getGetVotePollsByEndDateMethod = getGetVotePollsByEndDateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getVotePollsByEndDate"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getVotePollsByEndDate"))
              .build();
        }
      }
    }
    return getGetVotePollsByEndDateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse> getGetYesNoVotePollStateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getYesNoVotePollState",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse> getGetYesNoVotePollStateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse> getGetYesNoVotePollStateMethod;
    if ((getGetYesNoVotePollStateMethod = PlatformGrpc.getGetYesNoVotePollStateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetYesNoVotePollStateMethod = PlatformGrpc.getGetYesNoVotePollStateMethod) == null) {
          PlatformGrpc.getGetYesNoVotePollStateMethod = getGetYesNoVotePollStateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getYesNoVotePollState"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getYesNoVotePollState"))
              .build();
        }
      }
    }
    return getGetYesNoVotePollStateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse> getGetMasternodeYesNoVoteMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getMasternodeYesNoVote",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse> getGetMasternodeYesNoVoteMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse> getGetMasternodeYesNoVoteMethod;
    if ((getGetMasternodeYesNoVoteMethod = PlatformGrpc.getGetMasternodeYesNoVoteMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetMasternodeYesNoVoteMethod = PlatformGrpc.getGetMasternodeYesNoVoteMethod) == null) {
          PlatformGrpc.getGetMasternodeYesNoVoteMethod = getGetMasternodeYesNoVoteMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getMasternodeYesNoVote"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getMasternodeYesNoVote"))
              .build();
        }
      }
    }
    return getGetMasternodeYesNoVoteMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse> getGetEmergencySwitchesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getEmergencySwitches",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse> getGetEmergencySwitchesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse> getGetEmergencySwitchesMethod;
    if ((getGetEmergencySwitchesMethod = PlatformGrpc.getGetEmergencySwitchesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetEmergencySwitchesMethod = PlatformGrpc.getGetEmergencySwitchesMethod) == null) {
          PlatformGrpc.getGetEmergencySwitchesMethod = getGetEmergencySwitchesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getEmergencySwitches"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getEmergencySwitches"))
              .build();
        }
      }
    }
    return getGetEmergencySwitchesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse> getGetEmergencySwitchFlipsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getEmergencySwitchFlips",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse> getGetEmergencySwitchFlipsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse> getGetEmergencySwitchFlipsMethod;
    if ((getGetEmergencySwitchFlipsMethod = PlatformGrpc.getGetEmergencySwitchFlipsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetEmergencySwitchFlipsMethod = PlatformGrpc.getGetEmergencySwitchFlipsMethod) == null) {
          PlatformGrpc.getGetEmergencySwitchFlipsMethod = getGetEmergencySwitchFlipsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getEmergencySwitchFlips"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getEmergencySwitchFlips"))
              .build();
        }
      }
    }
    return getGetEmergencySwitchFlipsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse> getGetContractExecutionMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getContractExecution",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse> getGetContractExecutionMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse> getGetContractExecutionMethod;
    if ((getGetContractExecutionMethod = PlatformGrpc.getGetContractExecutionMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetContractExecutionMethod = PlatformGrpc.getGetContractExecutionMethod) == null) {
          PlatformGrpc.getGetContractExecutionMethod = getGetContractExecutionMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getContractExecution"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getContractExecution"))
              .build();
        }
      }
    }
    return getGetContractExecutionMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse> getGetPrefundedSpecializedBalanceMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getPrefundedSpecializedBalance",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse> getGetPrefundedSpecializedBalanceMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse> getGetPrefundedSpecializedBalanceMethod;
    if ((getGetPrefundedSpecializedBalanceMethod = PlatformGrpc.getGetPrefundedSpecializedBalanceMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetPrefundedSpecializedBalanceMethod = PlatformGrpc.getGetPrefundedSpecializedBalanceMethod) == null) {
          PlatformGrpc.getGetPrefundedSpecializedBalanceMethod = getGetPrefundedSpecializedBalanceMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getPrefundedSpecializedBalance"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getPrefundedSpecializedBalance"))
              .build();
        }
      }
    }
    return getGetPrefundedSpecializedBalanceMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse> getGetTotalCreditsInPlatformMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTotalCreditsInPlatform",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse> getGetTotalCreditsInPlatformMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse> getGetTotalCreditsInPlatformMethod;
    if ((getGetTotalCreditsInPlatformMethod = PlatformGrpc.getGetTotalCreditsInPlatformMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTotalCreditsInPlatformMethod = PlatformGrpc.getGetTotalCreditsInPlatformMethod) == null) {
          PlatformGrpc.getGetTotalCreditsInPlatformMethod = getGetTotalCreditsInPlatformMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTotalCreditsInPlatform"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTotalCreditsInPlatform"))
              .build();
        }
      }
    }
    return getGetTotalCreditsInPlatformMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse> getGetPathElementsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getPathElements",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse> getGetPathElementsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse> getGetPathElementsMethod;
    if ((getGetPathElementsMethod = PlatformGrpc.getGetPathElementsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetPathElementsMethod = PlatformGrpc.getGetPathElementsMethod) == null) {
          PlatformGrpc.getGetPathElementsMethod = getGetPathElementsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getPathElements"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getPathElements"))
              .build();
        }
      }
    }
    return getGetPathElementsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse> getGetStatusMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getStatus",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse> getGetStatusMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse> getGetStatusMethod;
    if ((getGetStatusMethod = PlatformGrpc.getGetStatusMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetStatusMethod = PlatformGrpc.getGetStatusMethod) == null) {
          PlatformGrpc.getGetStatusMethod = getGetStatusMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getStatus"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getStatus"))
              .build();
        }
      }
    }
    return getGetStatusMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse> getGetCurrentQuorumsInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getCurrentQuorumsInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse> getGetCurrentQuorumsInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse> getGetCurrentQuorumsInfoMethod;
    if ((getGetCurrentQuorumsInfoMethod = PlatformGrpc.getGetCurrentQuorumsInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetCurrentQuorumsInfoMethod = PlatformGrpc.getGetCurrentQuorumsInfoMethod) == null) {
          PlatformGrpc.getGetCurrentQuorumsInfoMethod = getGetCurrentQuorumsInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getCurrentQuorumsInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getCurrentQuorumsInfo"))
              .build();
        }
      }
    }
    return getGetCurrentQuorumsInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse> getGetIdentityTokenBalancesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityTokenBalances",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse> getGetIdentityTokenBalancesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse> getGetIdentityTokenBalancesMethod;
    if ((getGetIdentityTokenBalancesMethod = PlatformGrpc.getGetIdentityTokenBalancesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityTokenBalancesMethod = PlatformGrpc.getGetIdentityTokenBalancesMethod) == null) {
          PlatformGrpc.getGetIdentityTokenBalancesMethod = getGetIdentityTokenBalancesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityTokenBalances"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityTokenBalances"))
              .build();
        }
      }
    }
    return getGetIdentityTokenBalancesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse> getGetIdentitiesTokenBalancesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentitiesTokenBalances",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse> getGetIdentitiesTokenBalancesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse> getGetIdentitiesTokenBalancesMethod;
    if ((getGetIdentitiesTokenBalancesMethod = PlatformGrpc.getGetIdentitiesTokenBalancesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentitiesTokenBalancesMethod = PlatformGrpc.getGetIdentitiesTokenBalancesMethod) == null) {
          PlatformGrpc.getGetIdentitiesTokenBalancesMethod = getGetIdentitiesTokenBalancesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentitiesTokenBalances"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentitiesTokenBalances"))
              .build();
        }
      }
    }
    return getGetIdentitiesTokenBalancesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse> getGetIdentityTokenInfosMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentityTokenInfos",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse> getGetIdentityTokenInfosMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse> getGetIdentityTokenInfosMethod;
    if ((getGetIdentityTokenInfosMethod = PlatformGrpc.getGetIdentityTokenInfosMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentityTokenInfosMethod = PlatformGrpc.getGetIdentityTokenInfosMethod) == null) {
          PlatformGrpc.getGetIdentityTokenInfosMethod = getGetIdentityTokenInfosMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentityTokenInfos"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentityTokenInfos"))
              .build();
        }
      }
    }
    return getGetIdentityTokenInfosMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse> getGetIdentitiesTokenInfosMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getIdentitiesTokenInfos",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse> getGetIdentitiesTokenInfosMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse> getGetIdentitiesTokenInfosMethod;
    if ((getGetIdentitiesTokenInfosMethod = PlatformGrpc.getGetIdentitiesTokenInfosMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetIdentitiesTokenInfosMethod = PlatformGrpc.getGetIdentitiesTokenInfosMethod) == null) {
          PlatformGrpc.getGetIdentitiesTokenInfosMethod = getGetIdentitiesTokenInfosMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getIdentitiesTokenInfos"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getIdentitiesTokenInfos"))
              .build();
        }
      }
    }
    return getGetIdentitiesTokenInfosMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse> getGetTokenStatusesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTokenStatuses",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse> getGetTokenStatusesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse> getGetTokenStatusesMethod;
    if ((getGetTokenStatusesMethod = PlatformGrpc.getGetTokenStatusesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTokenStatusesMethod = PlatformGrpc.getGetTokenStatusesMethod) == null) {
          PlatformGrpc.getGetTokenStatusesMethod = getGetTokenStatusesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTokenStatuses"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTokenStatuses"))
              .build();
        }
      }
    }
    return getGetTokenStatusesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse> getGetTokenDirectPurchasePricesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTokenDirectPurchasePrices",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse> getGetTokenDirectPurchasePricesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse> getGetTokenDirectPurchasePricesMethod;
    if ((getGetTokenDirectPurchasePricesMethod = PlatformGrpc.getGetTokenDirectPurchasePricesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTokenDirectPurchasePricesMethod = PlatformGrpc.getGetTokenDirectPurchasePricesMethod) == null) {
          PlatformGrpc.getGetTokenDirectPurchasePricesMethod = getGetTokenDirectPurchasePricesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTokenDirectPurchasePrices"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTokenDirectPurchasePrices"))
              .build();
        }
      }
    }
    return getGetTokenDirectPurchasePricesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse> getGetTokenContractInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTokenContractInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse> getGetTokenContractInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse> getGetTokenContractInfoMethod;
    if ((getGetTokenContractInfoMethod = PlatformGrpc.getGetTokenContractInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTokenContractInfoMethod = PlatformGrpc.getGetTokenContractInfoMethod) == null) {
          PlatformGrpc.getGetTokenContractInfoMethod = getGetTokenContractInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTokenContractInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTokenContractInfo"))
              .build();
        }
      }
    }
    return getGetTokenContractInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse> getGetTokenPreProgrammedDistributionsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTokenPreProgrammedDistributions",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse> getGetTokenPreProgrammedDistributionsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse> getGetTokenPreProgrammedDistributionsMethod;
    if ((getGetTokenPreProgrammedDistributionsMethod = PlatformGrpc.getGetTokenPreProgrammedDistributionsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTokenPreProgrammedDistributionsMethod = PlatformGrpc.getGetTokenPreProgrammedDistributionsMethod) == null) {
          PlatformGrpc.getGetTokenPreProgrammedDistributionsMethod = getGetTokenPreProgrammedDistributionsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTokenPreProgrammedDistributions"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTokenPreProgrammedDistributions"))
              .build();
        }
      }
    }
    return getGetTokenPreProgrammedDistributionsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse> getGetTokenPerpetualDistributionLastClaimMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTokenPerpetualDistributionLastClaim",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse> getGetTokenPerpetualDistributionLastClaimMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse> getGetTokenPerpetualDistributionLastClaimMethod;
    if ((getGetTokenPerpetualDistributionLastClaimMethod = PlatformGrpc.getGetTokenPerpetualDistributionLastClaimMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTokenPerpetualDistributionLastClaimMethod = PlatformGrpc.getGetTokenPerpetualDistributionLastClaimMethod) == null) {
          PlatformGrpc.getGetTokenPerpetualDistributionLastClaimMethod = getGetTokenPerpetualDistributionLastClaimMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTokenPerpetualDistributionLastClaim"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTokenPerpetualDistributionLastClaim"))
              .build();
        }
      }
    }
    return getGetTokenPerpetualDistributionLastClaimMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse> getGetTokenTotalSupplyMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getTokenTotalSupply",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse> getGetTokenTotalSupplyMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse> getGetTokenTotalSupplyMethod;
    if ((getGetTokenTotalSupplyMethod = PlatformGrpc.getGetTokenTotalSupplyMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetTokenTotalSupplyMethod = PlatformGrpc.getGetTokenTotalSupplyMethod) == null) {
          PlatformGrpc.getGetTokenTotalSupplyMethod = getGetTokenTotalSupplyMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getTokenTotalSupply"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getTokenTotalSupply"))
              .build();
        }
      }
    }
    return getGetTokenTotalSupplyMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse> getGetGroupInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getGroupInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse> getGetGroupInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse> getGetGroupInfoMethod;
    if ((getGetGroupInfoMethod = PlatformGrpc.getGetGroupInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetGroupInfoMethod = PlatformGrpc.getGetGroupInfoMethod) == null) {
          PlatformGrpc.getGetGroupInfoMethod = getGetGroupInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getGroupInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getGroupInfo"))
              .build();
        }
      }
    }
    return getGetGroupInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse> getGetGroupInfosMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getGroupInfos",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse> getGetGroupInfosMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse> getGetGroupInfosMethod;
    if ((getGetGroupInfosMethod = PlatformGrpc.getGetGroupInfosMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetGroupInfosMethod = PlatformGrpc.getGetGroupInfosMethod) == null) {
          PlatformGrpc.getGetGroupInfosMethod = getGetGroupInfosMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getGroupInfos"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getGroupInfos"))
              .build();
        }
      }
    }
    return getGetGroupInfosMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse> getGetGroupActionsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getGroupActions",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse> getGetGroupActionsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse> getGetGroupActionsMethod;
    if ((getGetGroupActionsMethod = PlatformGrpc.getGetGroupActionsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetGroupActionsMethod = PlatformGrpc.getGetGroupActionsMethod) == null) {
          PlatformGrpc.getGetGroupActionsMethod = getGetGroupActionsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getGroupActions"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getGroupActions"))
              .build();
        }
      }
    }
    return getGetGroupActionsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse> getGetGroupActionSignersMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getGroupActionSigners",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse> getGetGroupActionSignersMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse> getGetGroupActionSignersMethod;
    if ((getGetGroupActionSignersMethod = PlatformGrpc.getGetGroupActionSignersMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetGroupActionSignersMethod = PlatformGrpc.getGetGroupActionSignersMethod) == null) {
          PlatformGrpc.getGetGroupActionSignersMethod = getGetGroupActionSignersMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getGroupActionSigners"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getGroupActionSigners"))
              .build();
        }
      }
    }
    return getGetGroupActionSignersMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse> getGetAddressInfoMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getAddressInfo",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse> getGetAddressInfoMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse> getGetAddressInfoMethod;
    if ((getGetAddressInfoMethod = PlatformGrpc.getGetAddressInfoMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetAddressInfoMethod = PlatformGrpc.getGetAddressInfoMethod) == null) {
          PlatformGrpc.getGetAddressInfoMethod = getGetAddressInfoMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getAddressInfo"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getAddressInfo"))
              .build();
        }
      }
    }
    return getGetAddressInfoMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse> getGetAddressesInfosMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getAddressesInfos",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse> getGetAddressesInfosMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse> getGetAddressesInfosMethod;
    if ((getGetAddressesInfosMethod = PlatformGrpc.getGetAddressesInfosMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetAddressesInfosMethod = PlatformGrpc.getGetAddressesInfosMethod) == null) {
          PlatformGrpc.getGetAddressesInfosMethod = getGetAddressesInfosMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getAddressesInfos"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getAddressesInfos"))
              .build();
        }
      }
    }
    return getGetAddressesInfosMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse> getGetAddressesPublicKeysMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getAddressesPublicKeys",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse> getGetAddressesPublicKeysMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse> getGetAddressesPublicKeysMethod;
    if ((getGetAddressesPublicKeysMethod = PlatformGrpc.getGetAddressesPublicKeysMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetAddressesPublicKeysMethod = PlatformGrpc.getGetAddressesPublicKeysMethod) == null) {
          PlatformGrpc.getGetAddressesPublicKeysMethod = getGetAddressesPublicKeysMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getAddressesPublicKeys"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getAddressesPublicKeys"))
              .build();
        }
      }
    }
    return getGetAddressesPublicKeysMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse> getGetAddressesTrunkStateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getAddressesTrunkState",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse> getGetAddressesTrunkStateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse> getGetAddressesTrunkStateMethod;
    if ((getGetAddressesTrunkStateMethod = PlatformGrpc.getGetAddressesTrunkStateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetAddressesTrunkStateMethod = PlatformGrpc.getGetAddressesTrunkStateMethod) == null) {
          PlatformGrpc.getGetAddressesTrunkStateMethod = getGetAddressesTrunkStateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getAddressesTrunkState"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getAddressesTrunkState"))
              .build();
        }
      }
    }
    return getGetAddressesTrunkStateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse> getGetAddressesBranchStateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getAddressesBranchState",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse> getGetAddressesBranchStateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse> getGetAddressesBranchStateMethod;
    if ((getGetAddressesBranchStateMethod = PlatformGrpc.getGetAddressesBranchStateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetAddressesBranchStateMethod = PlatformGrpc.getGetAddressesBranchStateMethod) == null) {
          PlatformGrpc.getGetAddressesBranchStateMethod = getGetAddressesBranchStateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getAddressesBranchState"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getAddressesBranchState"))
              .build();
        }
      }
    }
    return getGetAddressesBranchStateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse> getGetRecentAddressBalanceChangesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getRecentAddressBalanceChanges",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse> getGetRecentAddressBalanceChangesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse> getGetRecentAddressBalanceChangesMethod;
    if ((getGetRecentAddressBalanceChangesMethod = PlatformGrpc.getGetRecentAddressBalanceChangesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetRecentAddressBalanceChangesMethod = PlatformGrpc.getGetRecentAddressBalanceChangesMethod) == null) {
          PlatformGrpc.getGetRecentAddressBalanceChangesMethod = getGetRecentAddressBalanceChangesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getRecentAddressBalanceChanges"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getRecentAddressBalanceChanges"))
              .build();
        }
      }
    }
    return getGetRecentAddressBalanceChangesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse> getGetRecentCompactedAddressBalanceChangesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getRecentCompactedAddressBalanceChanges",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse> getGetRecentCompactedAddressBalanceChangesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse> getGetRecentCompactedAddressBalanceChangesMethod;
    if ((getGetRecentCompactedAddressBalanceChangesMethod = PlatformGrpc.getGetRecentCompactedAddressBalanceChangesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetRecentCompactedAddressBalanceChangesMethod = PlatformGrpc.getGetRecentCompactedAddressBalanceChangesMethod) == null) {
          PlatformGrpc.getGetRecentCompactedAddressBalanceChangesMethod = getGetRecentCompactedAddressBalanceChangesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getRecentCompactedAddressBalanceChanges"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getRecentCompactedAddressBalanceChanges"))
              .build();
        }
      }
    }
    return getGetRecentCompactedAddressBalanceChangesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse> getGetShieldedEncryptedNotesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getShieldedEncryptedNotes",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse> getGetShieldedEncryptedNotesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse> getGetShieldedEncryptedNotesMethod;
    if ((getGetShieldedEncryptedNotesMethod = PlatformGrpc.getGetShieldedEncryptedNotesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetShieldedEncryptedNotesMethod = PlatformGrpc.getGetShieldedEncryptedNotesMethod) == null) {
          PlatformGrpc.getGetShieldedEncryptedNotesMethod = getGetShieldedEncryptedNotesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getShieldedEncryptedNotes"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getShieldedEncryptedNotes"))
              .build();
        }
      }
    }
    return getGetShieldedEncryptedNotesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse> getGetShieldedAnchorsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getShieldedAnchors",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse> getGetShieldedAnchorsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse> getGetShieldedAnchorsMethod;
    if ((getGetShieldedAnchorsMethod = PlatformGrpc.getGetShieldedAnchorsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetShieldedAnchorsMethod = PlatformGrpc.getGetShieldedAnchorsMethod) == null) {
          PlatformGrpc.getGetShieldedAnchorsMethod = getGetShieldedAnchorsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getShieldedAnchors"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getShieldedAnchors"))
              .build();
        }
      }
    }
    return getGetShieldedAnchorsMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse> getGetMostRecentShieldedAnchorMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getMostRecentShieldedAnchor",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse> getGetMostRecentShieldedAnchorMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse> getGetMostRecentShieldedAnchorMethod;
    if ((getGetMostRecentShieldedAnchorMethod = PlatformGrpc.getGetMostRecentShieldedAnchorMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetMostRecentShieldedAnchorMethod = PlatformGrpc.getGetMostRecentShieldedAnchorMethod) == null) {
          PlatformGrpc.getGetMostRecentShieldedAnchorMethod = getGetMostRecentShieldedAnchorMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getMostRecentShieldedAnchor"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getMostRecentShieldedAnchor"))
              .build();
        }
      }
    }
    return getGetMostRecentShieldedAnchorMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse> getGetShieldedPoolStateMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getShieldedPoolState",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse> getGetShieldedPoolStateMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse> getGetShieldedPoolStateMethod;
    if ((getGetShieldedPoolStateMethod = PlatformGrpc.getGetShieldedPoolStateMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetShieldedPoolStateMethod = PlatformGrpc.getGetShieldedPoolStateMethod) == null) {
          PlatformGrpc.getGetShieldedPoolStateMethod = getGetShieldedPoolStateMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getShieldedPoolState"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getShieldedPoolState"))
              .build();
        }
      }
    }
    return getGetShieldedPoolStateMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse> getGetShieldedNotesCountMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getShieldedNotesCount",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse> getGetShieldedNotesCountMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse> getGetShieldedNotesCountMethod;
    if ((getGetShieldedNotesCountMethod = PlatformGrpc.getGetShieldedNotesCountMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetShieldedNotesCountMethod = PlatformGrpc.getGetShieldedNotesCountMethod) == null) {
          PlatformGrpc.getGetShieldedNotesCountMethod = getGetShieldedNotesCountMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getShieldedNotesCount"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getShieldedNotesCount"))
              .build();
        }
      }
    }
    return getGetShieldedNotesCountMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse> getGetShieldedNullifiersMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getShieldedNullifiers",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse> getGetShieldedNullifiersMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse> getGetShieldedNullifiersMethod;
    if ((getGetShieldedNullifiersMethod = PlatformGrpc.getGetShieldedNullifiersMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetShieldedNullifiersMethod = PlatformGrpc.getGetShieldedNullifiersMethod) == null) {
          PlatformGrpc.getGetShieldedNullifiersMethod = getGetShieldedNullifiersMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getShieldedNullifiers"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getShieldedNullifiers"))
              .build();
        }
      }
    }
    return getGetShieldedNullifiersMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse> getGetPrivateDocumentEntriesMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getPrivateDocumentEntries",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse> getGetPrivateDocumentEntriesMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse> getGetPrivateDocumentEntriesMethod;
    if ((getGetPrivateDocumentEntriesMethod = PlatformGrpc.getGetPrivateDocumentEntriesMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetPrivateDocumentEntriesMethod = PlatformGrpc.getGetPrivateDocumentEntriesMethod) == null) {
          PlatformGrpc.getGetPrivateDocumentEntriesMethod = getGetPrivateDocumentEntriesMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getPrivateDocumentEntries"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getPrivateDocumentEntries"))
              .build();
        }
      }
    }
    return getGetPrivateDocumentEntriesMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse> getGetOwnerTransactionsInBlockMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getOwnerTransactionsInBlock",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse> getGetOwnerTransactionsInBlockMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse> getGetOwnerTransactionsInBlockMethod;
    if ((getGetOwnerTransactionsInBlockMethod = PlatformGrpc.getGetOwnerTransactionsInBlockMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetOwnerTransactionsInBlockMethod = PlatformGrpc.getGetOwnerTransactionsInBlockMethod) == null) {
          PlatformGrpc.getGetOwnerTransactionsInBlockMethod = getGetOwnerTransactionsInBlockMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getOwnerTransactionsInBlock"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getOwnerTransactionsInBlock"))
              .build();
        }
      }
    }
    return getGetOwnerTransactionsInBlockMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse> getGetBlocksMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "getBlocks",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.UNARY)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse> getGetBlocksMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse> getGetBlocksMethod;
    if ((getGetBlocksMethod = PlatformGrpc.getGetBlocksMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getGetBlocksMethod = PlatformGrpc.getGetBlocksMethod) == null) {
          PlatformGrpc.getGetBlocksMethod = getGetBlocksMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest, org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.UNARY)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "getBlocks"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("getBlocks"))
              .build();
        }
      }
    }
    return getGetBlocksMethod;
  }

  private static volatile io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse> getSubscribeToEventsMethod;

  @io.grpc.stub.annotations.RpcMethod(
      fullMethodName = SERVICE_NAME + '/' + "subscribeToEvents",
      requestType = org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest.class,
      responseType = org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse.class,
      methodType = io.grpc.MethodDescriptor.MethodType.SERVER_STREAMING)
  public static io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest,
      org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse> getSubscribeToEventsMethod() {
    io.grpc.MethodDescriptor<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse> getSubscribeToEventsMethod;
    if ((getSubscribeToEventsMethod = PlatformGrpc.getSubscribeToEventsMethod) == null) {
      synchronized (PlatformGrpc.class) {
        if ((getSubscribeToEventsMethod = PlatformGrpc.getSubscribeToEventsMethod) == null) {
          PlatformGrpc.getSubscribeToEventsMethod = getSubscribeToEventsMethod =
              io.grpc.MethodDescriptor.<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest, org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse>newBuilder()
              .setType(io.grpc.MethodDescriptor.MethodType.SERVER_STREAMING)
              .setFullMethodName(generateFullMethodName(SERVICE_NAME, "subscribeToEvents"))
              .setSampledToLocalTracing(true)
              .setRequestMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest.getDefaultInstance()))
              .setResponseMarshaller(io.grpc.protobuf.ProtoUtils.marshaller(
                  org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse.getDefaultInstance()))
              .setSchemaDescriptor(new PlatformMethodDescriptorSupplier("subscribeToEvents"))
              .build();
        }
      }
    }
    return getSubscribeToEventsMethod;
  }

  /**
   * Creates a new async stub that supports all call types for the service
   */
  public static PlatformStub newStub(io.grpc.Channel channel) {
    io.grpc.stub.AbstractStub.StubFactory<PlatformStub> factory =
      new io.grpc.stub.AbstractStub.StubFactory<PlatformStub>() {
        @java.lang.Override
        public PlatformStub newStub(io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
          return new PlatformStub(channel, callOptions);
        }
      };
    return PlatformStub.newStub(factory, channel);
  }

  /**
   * Creates a new blocking-style stub that supports unary and streaming output calls on the service
   */
  public static PlatformBlockingStub newBlockingStub(
      io.grpc.Channel channel) {
    io.grpc.stub.AbstractStub.StubFactory<PlatformBlockingStub> factory =
      new io.grpc.stub.AbstractStub.StubFactory<PlatformBlockingStub>() {
        @java.lang.Override
        public PlatformBlockingStub newStub(io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
          return new PlatformBlockingStub(channel, callOptions);
        }
      };
    return PlatformBlockingStub.newStub(factory, channel);
  }

  /**
   * Creates a new ListenableFuture-style stub that supports unary calls on the service
   */
  public static PlatformFutureStub newFutureStub(
      io.grpc.Channel channel) {
    io.grpc.stub.AbstractStub.StubFactory<PlatformFutureStub> factory =
      new io.grpc.stub.AbstractStub.StubFactory<PlatformFutureStub>() {
        @java.lang.Override
        public PlatformFutureStub newStub(io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
          return new PlatformFutureStub(channel, callOptions);
        }
      };
    return PlatformFutureStub.newStub(factory, channel);
  }

  /**
   */
  public static abstract class PlatformImplBase implements io.grpc.BindableService {

    /**
     * <pre>
     * &#64;sdk-ignore: Write-only endpoint, not a query
     * </pre>
     */
    public void broadcastStateTransition(org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getBroadcastStateTransitionMethod(), responseObserver);
    }

    /**
     */
    public void getIdentity(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityKeysMethod(), responseObserver);
    }

    /**
     */
    public void getIdentitiesContractKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentitiesContractKeysMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityNonce(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityNonceMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityContractNonce(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityContractNonceMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityKeysRemainingBudgets(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityKeysRemainingBudgetsMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityBalance(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityBalanceMethod(), responseObserver);
    }

    /**
     */
    public void getIdentitiesBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentitiesBalancesMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityBalanceAndRevision(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityBalanceAndRevisionMethod(), responseObserver);
    }

    /**
     */
    public void getEvonodesProposedEpochBlocksByIds(org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetEvonodesProposedEpochBlocksByIdsMethod(), responseObserver);
    }

    /**
     */
    public void getEvonodesProposedEpochBlocksByRange(org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetEvonodesProposedEpochBlocksByRangeMethod(), responseObserver);
    }

    /**
     */
    public void getDataContract(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDataContractMethod(), responseObserver);
    }

    /**
     */
    public void getDataContractHistory(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDataContractHistoryMethod(), responseObserver);
    }

    /**
     */
    public void getDataContractsLatestVersions(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDataContractsLatestVersionsMethod(), responseObserver);
    }

    /**
     */
    public void getAssetLockOutpointInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetAssetLockOutpointInfoMethod(), responseObserver);
    }

    /**
     */
    public void getDataContracts(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDataContractsMethod(), responseObserver);
    }

    /**
     */
    public void getDataContractsByRange(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDataContractsByRangeMethod(), responseObserver);
    }

    /**
     */
    public void getContractGroupInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractGroupInfoMethod(), responseObserver);
    }

    /**
     */
    public void getContractGroupMembers(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractGroupMembersMethod(), responseObserver);
    }

    /**
     */
    public void getContractGroupsForContract(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractGroupsForContractMethod(), responseObserver);
    }

    /**
     */
    public void getContractModerationStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractModerationStatusMethod(), responseObserver);
    }

    /**
     */
    public void getContractModerationEntries(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractModerationEntriesMethod(), responseObserver);
    }

    /**
     */
    public void getContractDocumentRemovals(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractDocumentRemovalsMethod(), responseObserver);
    }

    /**
     */
    public void getContractTeamActions(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractTeamActionsMethod(), responseObserver);
    }

    /**
     */
    public void getContractTeamActionSigners(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractTeamActionSignersMethod(), responseObserver);
    }

    /**
     */
    public void getContractModerationActionCounts(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractModerationActionCountsMethod(), responseObserver);
    }

    /**
     */
    public void getContractFeePots(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractFeePotsMethod(), responseObserver);
    }

    /**
     * <pre>
     * What one identity holds of a contract's fee shares, with the owner fee pot
     * and what was paid out of it, which say what the holding is owed (protocol
     * version 16 and later)
     * </pre>
     */
    public void getContractFeeShareHolding(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractFeeShareHoldingMethod(), responseObserver);
    }

    /**
     * <pre>
     * One page of the identities that hold a contract's fee shares (protocol
     * version 16 and later)
     * </pre>
     */
    public void getContractFeeShareHolders(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractFeeShareHoldersMethod(), responseObserver);
    }

    /**
     * <pre>
     * One page of the open offers of a contract's fee shares for sale, in seller
     * id order (protocol version 16 and later)
     * </pre>
     */
    public void getContractFeeShareOffers(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractFeeShareOffersMethod(), responseObserver);
    }

    /**
     */
    public void getDocumentHistory(org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDocumentHistoryMethod(), responseObserver);
    }

    /**
     */
    public void getDocuments(org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetDocumentsMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityByPublicKeyHash(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityByPublicKeyHashMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityByNonUniquePublicKeyHash(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityByNonUniquePublicKeyHashMethod(), responseObserver);
    }

    /**
     */
    public void waitForStateTransitionResult(org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getWaitForStateTransitionResultMethod(), responseObserver);
    }

    /**
     * <pre>
     * What the node answering knows of a state transition, by hash, without
     * waiting: committed, in its mempool, or unknown to it. Unproved and per node
     * (protocol version 15 and later)
     * </pre>
     */
    public void getRecentStateTransitionStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetRecentStateTransitionStatusMethod(), responseObserver);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Consensus params fetched via Tenderdash RPC
     * </pre>
     */
    public void getConsensusParams(org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetConsensusParamsMethod(), responseObserver);
    }

    /**
     */
    public void getProtocolVersionUpgradeState(org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetProtocolVersionUpgradeStateMethod(), responseObserver);
    }

    /**
     */
    public void getProtocolVersionUpgradeVoteStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetProtocolVersionUpgradeVoteStatusMethod(), responseObserver);
    }

    /**
     */
    public void getEpochsInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetEpochsInfoMethod(), responseObserver);
    }

    /**
     */
    public void getFinalizedEpochInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetFinalizedEpochInfosMethod(), responseObserver);
    }

    /**
     * <pre>
     * What votes are currently happening for a specific contested index
     * </pre>
     */
    public void getContestedResources(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContestedResourcesMethod(), responseObserver);
    }

    /**
     * <pre>
     * What's the state of a contested resource vote? (ie who is winning?)
     * </pre>
     */
    public void getContestedResourceVoteState(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContestedResourceVoteStateMethod(), responseObserver);
    }

    /**
     * <pre>
     * Who voted for a contested resource to go to a specific identity?
     * </pre>
     */
    public void getContestedResourceVotersForIdentity(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContestedResourceVotersForIdentityMethod(), responseObserver);
    }

    /**
     * <pre>
     * How did an identity vote?
     * </pre>
     */
    public void getContestedResourceIdentityVotes(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContestedResourceIdentityVotesMethod(), responseObserver);
    }

    /**
     * <pre>
     * What vote polls will end soon?
     * </pre>
     */
    public void getVotePollsByEndDate(org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetVotePollsByEndDateMethod(), responseObserver);
    }

    /**
     * <pre>
     * Where is a yes/no vote poll: open, or finished with what result, and its
     * tallies (protocol version 15 and later)
     * </pre>
     */
    public void getYesNoVotePollState(org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetYesNoVotePollStateMethod(), responseObserver);
    }

    /**
     * <pre>
     * How did a masternode answer a yes/no vote poll? (protocol version 15 and
     * later)
     * </pre>
     */
    public void getMasternodeYesNoVote(org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetMasternodeYesNoVoteMethod(), responseObserver);
    }

    /**
     * <pre>
     * Where does each emergency switch stand: how many evonodes have it flipped,
     * until when the feature it gates is paused, and whether the feature is off
     * (protocol version 16 and later)
     * </pre>
     */
    public void getEmergencySwitches(org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetEmergencySwitchesMethod(), responseObserver);
    }

    /**
     * <pre>
     * Which evonodes voted on an emergency switch, and how? (protocol version 16
     * and later)
     * </pre>
     */
    public void getEmergencySwitchFlips(org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetEmergencySwitchFlipsMethod(), responseObserver);
    }

    /**
     * <pre>
     * What is kept about contracts with code: their versions and modules, the
     * credits they hold, their receipts and scheduled calls, and the polls of the
     * evonodes about them (protocol version 17 and later)
     * </pre>
     */
    public void getContractExecution(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetContractExecutionMethod(), responseObserver);
    }

    /**
     */
    public void getPrefundedSpecializedBalance(org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetPrefundedSpecializedBalanceMethod(), responseObserver);
    }

    /**
     */
    public void getTotalCreditsInPlatform(org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTotalCreditsInPlatformMethod(), responseObserver);
    }

    /**
     */
    public void getPathElements(org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetPathElementsMethod(), responseObserver);
    }

    /**
     */
    public void getStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetStatusMethod(), responseObserver);
    }

    /**
     */
    public void getCurrentQuorumsInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetCurrentQuorumsInfoMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityTokenBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityTokenBalancesMethod(), responseObserver);
    }

    /**
     */
    public void getIdentitiesTokenBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentitiesTokenBalancesMethod(), responseObserver);
    }

    /**
     */
    public void getIdentityTokenInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentityTokenInfosMethod(), responseObserver);
    }

    /**
     */
    public void getIdentitiesTokenInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetIdentitiesTokenInfosMethod(), responseObserver);
    }

    /**
     */
    public void getTokenStatuses(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTokenStatusesMethod(), responseObserver);
    }

    /**
     */
    public void getTokenDirectPurchasePrices(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTokenDirectPurchasePricesMethod(), responseObserver);
    }

    /**
     */
    public void getTokenContractInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTokenContractInfoMethod(), responseObserver);
    }

    /**
     */
    public void getTokenPreProgrammedDistributions(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTokenPreProgrammedDistributionsMethod(), responseObserver);
    }

    /**
     */
    public void getTokenPerpetualDistributionLastClaim(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTokenPerpetualDistributionLastClaimMethod(), responseObserver);
    }

    /**
     */
    public void getTokenTotalSupply(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetTokenTotalSupplyMethod(), responseObserver);
    }

    /**
     */
    public void getGroupInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetGroupInfoMethod(), responseObserver);
    }

    /**
     */
    public void getGroupInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetGroupInfosMethod(), responseObserver);
    }

    /**
     */
    public void getGroupActions(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetGroupActionsMethod(), responseObserver);
    }

    /**
     */
    public void getGroupActionSigners(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetGroupActionSignersMethod(), responseObserver);
    }

    /**
     */
    public void getAddressInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetAddressInfoMethod(), responseObserver);
    }

    /**
     */
    public void getAddressesInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetAddressesInfosMethod(), responseObserver);
    }

    /**
     * <pre>
     * The public key each of some P2PQKH platform addresses has stored, so a
     * spend can carry a short witness (protocol version 16 and later)
     * </pre>
     */
    public void getAddressesPublicKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetAddressesPublicKeysMethod(), responseObserver);
    }

    /**
     */
    public void getAddressesTrunkState(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetAddressesTrunkStateMethod(), responseObserver);
    }

    /**
     */
    public void getAddressesBranchState(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetAddressesBranchStateMethod(), responseObserver);
    }

    /**
     */
    public void getRecentAddressBalanceChanges(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetRecentAddressBalanceChangesMethod(), responseObserver);
    }

    /**
     */
    public void getRecentCompactedAddressBalanceChanges(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetRecentCompactedAddressBalanceChangesMethod(), responseObserver);
    }

    /**
     */
    public void getShieldedEncryptedNotes(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetShieldedEncryptedNotesMethod(), responseObserver);
    }

    /**
     */
    public void getShieldedAnchors(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetShieldedAnchorsMethod(), responseObserver);
    }

    /**
     */
    public void getMostRecentShieldedAnchor(org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetMostRecentShieldedAnchorMethod(), responseObserver);
    }

    /**
     */
    public void getShieldedPoolState(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetShieldedPoolStateMethod(), responseObserver);
    }

    /**
     */
    public void getShieldedNotesCount(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetShieldedNotesCountMethod(), responseObserver);
    }

    /**
     */
    public void getShieldedNullifiers(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetShieldedNullifiersMethod(), responseObserver);
    }

    /**
     */
    public void getPrivateDocumentEntries(org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetPrivateDocumentEntriesMethod(), responseObserver);
    }

    /**
     * <pre>
     * The state transitions one owner has in the Tenderdash block at a height.
     * DAPI answers it from Tenderdash. Without `prove` the client trusts the node.
     * </pre>
     */
    public void getOwnerTransactionsInBlock(org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetOwnerTransactionsInBlockMethod(), responseObserver);
    }

    /**
     * <pre>
     * Up to 10 consecutive Tenderdash blocks. DAPI answers it from Tenderdash; without
     * `prove` the client trusts the node. This is for looking blocks up, not for
     * syncing a chain: the gateway allows each IP very few of these requests.
     * </pre>
     */
    public void getBlocks(org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getGetBlocksMethod(), responseObserver);
    }

    /**
     * <pre>
     * Streams every committed, successfully executed state transition that matches
     * one of the request's filters, block by block, from a chosen height onward.
     * Served by DAPI from the Tenderdash block store; see
     * `SubscribeToEventsResponse` for the stream contract.
     * </pre>
     */
    public void subscribeToEvents(org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse> responseObserver) {
      io.grpc.stub.ServerCalls.asyncUnimplementedUnaryCall(getSubscribeToEventsMethod(), responseObserver);
    }

    @java.lang.Override public final io.grpc.ServerServiceDefinition bindService() {
      return io.grpc.ServerServiceDefinition.builder(getServiceDescriptor())
          .addMethod(
            getBroadcastStateTransitionMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse>(
                  this, METHODID_BROADCAST_STATE_TRANSITION)))
          .addMethod(
            getGetIdentityMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse>(
                  this, METHODID_GET_IDENTITY)))
          .addMethod(
            getGetIdentityKeysMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse>(
                  this, METHODID_GET_IDENTITY_KEYS)))
          .addMethod(
            getGetIdentitiesContractKeysMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse>(
                  this, METHODID_GET_IDENTITIES_CONTRACT_KEYS)))
          .addMethod(
            getGetIdentityNonceMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse>(
                  this, METHODID_GET_IDENTITY_NONCE)))
          .addMethod(
            getGetIdentityContractNonceMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse>(
                  this, METHODID_GET_IDENTITY_CONTRACT_NONCE)))
          .addMethod(
            getGetIdentityKeysRemainingBudgetsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse>(
                  this, METHODID_GET_IDENTITY_KEYS_REMAINING_BUDGETS)))
          .addMethod(
            getGetIdentityBalanceMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse>(
                  this, METHODID_GET_IDENTITY_BALANCE)))
          .addMethod(
            getGetIdentitiesBalancesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse>(
                  this, METHODID_GET_IDENTITIES_BALANCES)))
          .addMethod(
            getGetIdentityBalanceAndRevisionMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse>(
                  this, METHODID_GET_IDENTITY_BALANCE_AND_REVISION)))
          .addMethod(
            getGetEvonodesProposedEpochBlocksByIdsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse>(
                  this, METHODID_GET_EVONODES_PROPOSED_EPOCH_BLOCKS_BY_IDS)))
          .addMethod(
            getGetEvonodesProposedEpochBlocksByRangeMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse>(
                  this, METHODID_GET_EVONODES_PROPOSED_EPOCH_BLOCKS_BY_RANGE)))
          .addMethod(
            getGetDataContractMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse>(
                  this, METHODID_GET_DATA_CONTRACT)))
          .addMethod(
            getGetDataContractHistoryMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse>(
                  this, METHODID_GET_DATA_CONTRACT_HISTORY)))
          .addMethod(
            getGetDataContractsLatestVersionsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse>(
                  this, METHODID_GET_DATA_CONTRACTS_LATEST_VERSIONS)))
          .addMethod(
            getGetAssetLockOutpointInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse>(
                  this, METHODID_GET_ASSET_LOCK_OUTPOINT_INFO)))
          .addMethod(
            getGetDataContractsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse>(
                  this, METHODID_GET_DATA_CONTRACTS)))
          .addMethod(
            getGetDataContractsByRangeMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse>(
                  this, METHODID_GET_DATA_CONTRACTS_BY_RANGE)))
          .addMethod(
            getGetContractGroupInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse>(
                  this, METHODID_GET_CONTRACT_GROUP_INFO)))
          .addMethod(
            getGetContractGroupMembersMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse>(
                  this, METHODID_GET_CONTRACT_GROUP_MEMBERS)))
          .addMethod(
            getGetContractGroupsForContractMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse>(
                  this, METHODID_GET_CONTRACT_GROUPS_FOR_CONTRACT)))
          .addMethod(
            getGetContractModerationStatusMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse>(
                  this, METHODID_GET_CONTRACT_MODERATION_STATUS)))
          .addMethod(
            getGetContractModerationEntriesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse>(
                  this, METHODID_GET_CONTRACT_MODERATION_ENTRIES)))
          .addMethod(
            getGetContractDocumentRemovalsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse>(
                  this, METHODID_GET_CONTRACT_DOCUMENT_REMOVALS)))
          .addMethod(
            getGetContractTeamActionsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse>(
                  this, METHODID_GET_CONTRACT_TEAM_ACTIONS)))
          .addMethod(
            getGetContractTeamActionSignersMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse>(
                  this, METHODID_GET_CONTRACT_TEAM_ACTION_SIGNERS)))
          .addMethod(
            getGetContractModerationActionCountsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse>(
                  this, METHODID_GET_CONTRACT_MODERATION_ACTION_COUNTS)))
          .addMethod(
            getGetContractFeePotsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse>(
                  this, METHODID_GET_CONTRACT_FEE_POTS)))
          .addMethod(
            getGetContractFeeShareHoldingMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse>(
                  this, METHODID_GET_CONTRACT_FEE_SHARE_HOLDING)))
          .addMethod(
            getGetContractFeeShareHoldersMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse>(
                  this, METHODID_GET_CONTRACT_FEE_SHARE_HOLDERS)))
          .addMethod(
            getGetContractFeeShareOffersMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse>(
                  this, METHODID_GET_CONTRACT_FEE_SHARE_OFFERS)))
          .addMethod(
            getGetDocumentHistoryMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse>(
                  this, METHODID_GET_DOCUMENT_HISTORY)))
          .addMethod(
            getGetDocumentsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse>(
                  this, METHODID_GET_DOCUMENTS)))
          .addMethod(
            getGetIdentityByPublicKeyHashMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse>(
                  this, METHODID_GET_IDENTITY_BY_PUBLIC_KEY_HASH)))
          .addMethod(
            getGetIdentityByNonUniquePublicKeyHashMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse>(
                  this, METHODID_GET_IDENTITY_BY_NON_UNIQUE_PUBLIC_KEY_HASH)))
          .addMethod(
            getWaitForStateTransitionResultMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse>(
                  this, METHODID_WAIT_FOR_STATE_TRANSITION_RESULT)))
          .addMethod(
            getGetRecentStateTransitionStatusMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse>(
                  this, METHODID_GET_RECENT_STATE_TRANSITION_STATUS)))
          .addMethod(
            getGetConsensusParamsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse>(
                  this, METHODID_GET_CONSENSUS_PARAMS)))
          .addMethod(
            getGetProtocolVersionUpgradeStateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse>(
                  this, METHODID_GET_PROTOCOL_VERSION_UPGRADE_STATE)))
          .addMethod(
            getGetProtocolVersionUpgradeVoteStatusMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse>(
                  this, METHODID_GET_PROTOCOL_VERSION_UPGRADE_VOTE_STATUS)))
          .addMethod(
            getGetEpochsInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse>(
                  this, METHODID_GET_EPOCHS_INFO)))
          .addMethod(
            getGetFinalizedEpochInfosMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse>(
                  this, METHODID_GET_FINALIZED_EPOCH_INFOS)))
          .addMethod(
            getGetContestedResourcesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse>(
                  this, METHODID_GET_CONTESTED_RESOURCES)))
          .addMethod(
            getGetContestedResourceVoteStateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse>(
                  this, METHODID_GET_CONTESTED_RESOURCE_VOTE_STATE)))
          .addMethod(
            getGetContestedResourceVotersForIdentityMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse>(
                  this, METHODID_GET_CONTESTED_RESOURCE_VOTERS_FOR_IDENTITY)))
          .addMethod(
            getGetContestedResourceIdentityVotesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse>(
                  this, METHODID_GET_CONTESTED_RESOURCE_IDENTITY_VOTES)))
          .addMethod(
            getGetVotePollsByEndDateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse>(
                  this, METHODID_GET_VOTE_POLLS_BY_END_DATE)))
          .addMethod(
            getGetYesNoVotePollStateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse>(
                  this, METHODID_GET_YES_NO_VOTE_POLL_STATE)))
          .addMethod(
            getGetMasternodeYesNoVoteMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse>(
                  this, METHODID_GET_MASTERNODE_YES_NO_VOTE)))
          .addMethod(
            getGetEmergencySwitchesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse>(
                  this, METHODID_GET_EMERGENCY_SWITCHES)))
          .addMethod(
            getGetEmergencySwitchFlipsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse>(
                  this, METHODID_GET_EMERGENCY_SWITCH_FLIPS)))
          .addMethod(
            getGetContractExecutionMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse>(
                  this, METHODID_GET_CONTRACT_EXECUTION)))
          .addMethod(
            getGetPrefundedSpecializedBalanceMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse>(
                  this, METHODID_GET_PREFUNDED_SPECIALIZED_BALANCE)))
          .addMethod(
            getGetTotalCreditsInPlatformMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse>(
                  this, METHODID_GET_TOTAL_CREDITS_IN_PLATFORM)))
          .addMethod(
            getGetPathElementsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse>(
                  this, METHODID_GET_PATH_ELEMENTS)))
          .addMethod(
            getGetStatusMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse>(
                  this, METHODID_GET_STATUS)))
          .addMethod(
            getGetCurrentQuorumsInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse>(
                  this, METHODID_GET_CURRENT_QUORUMS_INFO)))
          .addMethod(
            getGetIdentityTokenBalancesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse>(
                  this, METHODID_GET_IDENTITY_TOKEN_BALANCES)))
          .addMethod(
            getGetIdentitiesTokenBalancesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse>(
                  this, METHODID_GET_IDENTITIES_TOKEN_BALANCES)))
          .addMethod(
            getGetIdentityTokenInfosMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse>(
                  this, METHODID_GET_IDENTITY_TOKEN_INFOS)))
          .addMethod(
            getGetIdentitiesTokenInfosMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse>(
                  this, METHODID_GET_IDENTITIES_TOKEN_INFOS)))
          .addMethod(
            getGetTokenStatusesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse>(
                  this, METHODID_GET_TOKEN_STATUSES)))
          .addMethod(
            getGetTokenDirectPurchasePricesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse>(
                  this, METHODID_GET_TOKEN_DIRECT_PURCHASE_PRICES)))
          .addMethod(
            getGetTokenContractInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse>(
                  this, METHODID_GET_TOKEN_CONTRACT_INFO)))
          .addMethod(
            getGetTokenPreProgrammedDistributionsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse>(
                  this, METHODID_GET_TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS)))
          .addMethod(
            getGetTokenPerpetualDistributionLastClaimMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse>(
                  this, METHODID_GET_TOKEN_PERPETUAL_DISTRIBUTION_LAST_CLAIM)))
          .addMethod(
            getGetTokenTotalSupplyMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse>(
                  this, METHODID_GET_TOKEN_TOTAL_SUPPLY)))
          .addMethod(
            getGetGroupInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse>(
                  this, METHODID_GET_GROUP_INFO)))
          .addMethod(
            getGetGroupInfosMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse>(
                  this, METHODID_GET_GROUP_INFOS)))
          .addMethod(
            getGetGroupActionsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse>(
                  this, METHODID_GET_GROUP_ACTIONS)))
          .addMethod(
            getGetGroupActionSignersMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse>(
                  this, METHODID_GET_GROUP_ACTION_SIGNERS)))
          .addMethod(
            getGetAddressInfoMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse>(
                  this, METHODID_GET_ADDRESS_INFO)))
          .addMethod(
            getGetAddressesInfosMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse>(
                  this, METHODID_GET_ADDRESSES_INFOS)))
          .addMethod(
            getGetAddressesPublicKeysMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse>(
                  this, METHODID_GET_ADDRESSES_PUBLIC_KEYS)))
          .addMethod(
            getGetAddressesTrunkStateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse>(
                  this, METHODID_GET_ADDRESSES_TRUNK_STATE)))
          .addMethod(
            getGetAddressesBranchStateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse>(
                  this, METHODID_GET_ADDRESSES_BRANCH_STATE)))
          .addMethod(
            getGetRecentAddressBalanceChangesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse>(
                  this, METHODID_GET_RECENT_ADDRESS_BALANCE_CHANGES)))
          .addMethod(
            getGetRecentCompactedAddressBalanceChangesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse>(
                  this, METHODID_GET_RECENT_COMPACTED_ADDRESS_BALANCE_CHANGES)))
          .addMethod(
            getGetShieldedEncryptedNotesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse>(
                  this, METHODID_GET_SHIELDED_ENCRYPTED_NOTES)))
          .addMethod(
            getGetShieldedAnchorsMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse>(
                  this, METHODID_GET_SHIELDED_ANCHORS)))
          .addMethod(
            getGetMostRecentShieldedAnchorMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse>(
                  this, METHODID_GET_MOST_RECENT_SHIELDED_ANCHOR)))
          .addMethod(
            getGetShieldedPoolStateMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse>(
                  this, METHODID_GET_SHIELDED_POOL_STATE)))
          .addMethod(
            getGetShieldedNotesCountMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse>(
                  this, METHODID_GET_SHIELDED_NOTES_COUNT)))
          .addMethod(
            getGetShieldedNullifiersMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse>(
                  this, METHODID_GET_SHIELDED_NULLIFIERS)))
          .addMethod(
            getGetPrivateDocumentEntriesMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse>(
                  this, METHODID_GET_PRIVATE_DOCUMENT_ENTRIES)))
          .addMethod(
            getGetOwnerTransactionsInBlockMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse>(
                  this, METHODID_GET_OWNER_TRANSACTIONS_IN_BLOCK)))
          .addMethod(
            getGetBlocksMethod(),
            io.grpc.stub.ServerCalls.asyncUnaryCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse>(
                  this, METHODID_GET_BLOCKS)))
          .addMethod(
            getSubscribeToEventsMethod(),
            io.grpc.stub.ServerCalls.asyncServerStreamingCall(
              new MethodHandlers<
                org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest,
                org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse>(
                  this, METHODID_SUBSCRIBE_TO_EVENTS)))
          .build();
    }
  }

  /**
   */
  public static final class PlatformStub extends io.grpc.stub.AbstractAsyncStub<PlatformStub> {
    private PlatformStub(
        io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
      super(channel, callOptions);
    }

    @java.lang.Override
    protected PlatformStub build(
        io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
      return new PlatformStub(channel, callOptions);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Write-only endpoint, not a query
     * </pre>
     */
    public void broadcastStateTransition(org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getBroadcastStateTransitionMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentity(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityKeysMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentitiesContractKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentitiesContractKeysMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityNonce(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityNonceMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityContractNonce(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityContractNonceMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityKeysRemainingBudgets(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityKeysRemainingBudgetsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityBalance(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityBalanceMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentitiesBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentitiesBalancesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityBalanceAndRevision(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityBalanceAndRevisionMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getEvonodesProposedEpochBlocksByIds(org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetEvonodesProposedEpochBlocksByIdsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getEvonodesProposedEpochBlocksByRange(org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetEvonodesProposedEpochBlocksByRangeMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDataContract(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDataContractMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDataContractHistory(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDataContractHistoryMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDataContractsLatestVersions(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDataContractsLatestVersionsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getAssetLockOutpointInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetAssetLockOutpointInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDataContracts(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDataContractsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDataContractsByRange(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDataContractsByRangeMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractGroupInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractGroupInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractGroupMembers(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractGroupMembersMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractGroupsForContract(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractGroupsForContractMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractModerationStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractModerationStatusMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractModerationEntries(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractModerationEntriesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractDocumentRemovals(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractDocumentRemovalsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractTeamActions(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractTeamActionsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractTeamActionSigners(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractTeamActionSignersMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractModerationActionCounts(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractModerationActionCountsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getContractFeePots(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractFeePotsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * What one identity holds of a contract's fee shares, with the owner fee pot
     * and what was paid out of it, which say what the holding is owed (protocol
     * version 16 and later)
     * </pre>
     */
    public void getContractFeeShareHolding(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractFeeShareHoldingMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * One page of the identities that hold a contract's fee shares (protocol
     * version 16 and later)
     * </pre>
     */
    public void getContractFeeShareHolders(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractFeeShareHoldersMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * One page of the open offers of a contract's fee shares for sale, in seller
     * id order (protocol version 16 and later)
     * </pre>
     */
    public void getContractFeeShareOffers(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractFeeShareOffersMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDocumentHistory(org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDocumentHistoryMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getDocuments(org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetDocumentsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityByPublicKeyHash(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityByPublicKeyHashMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityByNonUniquePublicKeyHash(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityByNonUniquePublicKeyHashMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void waitForStateTransitionResult(org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getWaitForStateTransitionResultMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * What the node answering knows of a state transition, by hash, without
     * waiting: committed, in its mempool, or unknown to it. Unproved and per node
     * (protocol version 15 and later)
     * </pre>
     */
    public void getRecentStateTransitionStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetRecentStateTransitionStatusMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Consensus params fetched via Tenderdash RPC
     * </pre>
     */
    public void getConsensusParams(org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetConsensusParamsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getProtocolVersionUpgradeState(org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetProtocolVersionUpgradeStateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getProtocolVersionUpgradeVoteStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetProtocolVersionUpgradeVoteStatusMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getEpochsInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetEpochsInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getFinalizedEpochInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetFinalizedEpochInfosMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * What votes are currently happening for a specific contested index
     * </pre>
     */
    public void getContestedResources(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContestedResourcesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * What's the state of a contested resource vote? (ie who is winning?)
     * </pre>
     */
    public void getContestedResourceVoteState(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContestedResourceVoteStateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * Who voted for a contested resource to go to a specific identity?
     * </pre>
     */
    public void getContestedResourceVotersForIdentity(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContestedResourceVotersForIdentityMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * How did an identity vote?
     * </pre>
     */
    public void getContestedResourceIdentityVotes(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContestedResourceIdentityVotesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * What vote polls will end soon?
     * </pre>
     */
    public void getVotePollsByEndDate(org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetVotePollsByEndDateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * Where is a yes/no vote poll: open, or finished with what result, and its
     * tallies (protocol version 15 and later)
     * </pre>
     */
    public void getYesNoVotePollState(org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetYesNoVotePollStateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * How did a masternode answer a yes/no vote poll? (protocol version 15 and
     * later)
     * </pre>
     */
    public void getMasternodeYesNoVote(org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetMasternodeYesNoVoteMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * Where does each emergency switch stand: how many evonodes have it flipped,
     * until when the feature it gates is paused, and whether the feature is off
     * (protocol version 16 and later)
     * </pre>
     */
    public void getEmergencySwitches(org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetEmergencySwitchesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * Which evonodes voted on an emergency switch, and how? (protocol version 16
     * and later)
     * </pre>
     */
    public void getEmergencySwitchFlips(org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetEmergencySwitchFlipsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * What is kept about contracts with code: their versions and modules, the
     * credits they hold, their receipts and scheduled calls, and the polls of the
     * evonodes about them (protocol version 17 and later)
     * </pre>
     */
    public void getContractExecution(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetContractExecutionMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getPrefundedSpecializedBalance(org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetPrefundedSpecializedBalanceMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTotalCreditsInPlatform(org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTotalCreditsInPlatformMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getPathElements(org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetPathElementsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetStatusMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getCurrentQuorumsInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetCurrentQuorumsInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityTokenBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityTokenBalancesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentitiesTokenBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentitiesTokenBalancesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentityTokenInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentityTokenInfosMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getIdentitiesTokenInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetIdentitiesTokenInfosMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTokenStatuses(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTokenStatusesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTokenDirectPurchasePrices(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTokenDirectPurchasePricesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTokenContractInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTokenContractInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTokenPreProgrammedDistributions(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTokenPreProgrammedDistributionsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTokenPerpetualDistributionLastClaim(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTokenPerpetualDistributionLastClaimMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getTokenTotalSupply(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetTokenTotalSupplyMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getGroupInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetGroupInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getGroupInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetGroupInfosMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getGroupActions(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetGroupActionsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getGroupActionSigners(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetGroupActionSignersMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getAddressInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetAddressInfoMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getAddressesInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetAddressesInfosMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * The public key each of some P2PQKH platform addresses has stored, so a
     * spend can carry a short witness (protocol version 16 and later)
     * </pre>
     */
    public void getAddressesPublicKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetAddressesPublicKeysMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getAddressesTrunkState(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetAddressesTrunkStateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getAddressesBranchState(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetAddressesBranchStateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getRecentAddressBalanceChanges(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetRecentAddressBalanceChangesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getRecentCompactedAddressBalanceChanges(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetRecentCompactedAddressBalanceChangesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getShieldedEncryptedNotes(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetShieldedEncryptedNotesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getShieldedAnchors(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetShieldedAnchorsMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getMostRecentShieldedAnchor(org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetMostRecentShieldedAnchorMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getShieldedPoolState(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetShieldedPoolStateMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getShieldedNotesCount(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetShieldedNotesCountMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getShieldedNullifiers(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetShieldedNullifiersMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     */
    public void getPrivateDocumentEntries(org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetPrivateDocumentEntriesMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * The state transitions one owner has in the Tenderdash block at a height.
     * DAPI answers it from Tenderdash. Without `prove` the client trusts the node.
     * </pre>
     */
    public void getOwnerTransactionsInBlock(org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetOwnerTransactionsInBlockMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * Up to 10 consecutive Tenderdash blocks. DAPI answers it from Tenderdash; without
     * `prove` the client trusts the node. This is for looking blocks up, not for
     * syncing a chain: the gateway allows each IP very few of these requests.
     * </pre>
     */
    public void getBlocks(org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncUnaryCall(
          getChannel().newCall(getGetBlocksMethod(), getCallOptions()), request, responseObserver);
    }

    /**
     * <pre>
     * Streams every committed, successfully executed state transition that matches
     * one of the request's filters, block by block, from a chosen height onward.
     * Served by DAPI from the Tenderdash block store; see
     * `SubscribeToEventsResponse` for the stream contract.
     * </pre>
     */
    public void subscribeToEvents(org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest request,
        io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse> responseObserver) {
      io.grpc.stub.ClientCalls.asyncServerStreamingCall(
          getChannel().newCall(getSubscribeToEventsMethod(), getCallOptions()), request, responseObserver);
    }
  }

  /**
   */
  public static final class PlatformBlockingStub extends io.grpc.stub.AbstractBlockingStub<PlatformBlockingStub> {
    private PlatformBlockingStub(
        io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
      super(channel, callOptions);
    }

    @java.lang.Override
    protected PlatformBlockingStub build(
        io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
      return new PlatformBlockingStub(channel, callOptions);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Write-only endpoint, not a query
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse broadcastStateTransition(org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getBroadcastStateTransitionMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse getIdentity(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse getIdentityKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityKeysMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse getIdentitiesContractKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentitiesContractKeysMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse getIdentityNonce(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityNonceMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse getIdentityContractNonce(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityContractNonceMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse getIdentityKeysRemainingBudgets(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityKeysRemainingBudgetsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse getIdentityBalance(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityBalanceMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse getIdentitiesBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentitiesBalancesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse getIdentityBalanceAndRevision(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityBalanceAndRevisionMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse getEvonodesProposedEpochBlocksByIds(org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetEvonodesProposedEpochBlocksByIdsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse getEvonodesProposedEpochBlocksByRange(org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetEvonodesProposedEpochBlocksByRangeMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse getDataContract(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDataContractMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse getDataContractHistory(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDataContractHistoryMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse getDataContractsLatestVersions(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDataContractsLatestVersionsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse getAssetLockOutpointInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetAssetLockOutpointInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse getDataContracts(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDataContractsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse getDataContractsByRange(org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDataContractsByRangeMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse getContractGroupInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractGroupInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse getContractGroupMembers(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractGroupMembersMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse getContractGroupsForContract(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractGroupsForContractMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse getContractModerationStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractModerationStatusMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse getContractModerationEntries(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractModerationEntriesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse getContractDocumentRemovals(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractDocumentRemovalsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse getContractTeamActions(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractTeamActionsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse getContractTeamActionSigners(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractTeamActionSignersMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse getContractModerationActionCounts(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractModerationActionCountsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse getContractFeePots(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractFeePotsMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * What one identity holds of a contract's fee shares, with the owner fee pot
     * and what was paid out of it, which say what the holding is owed (protocol
     * version 16 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse getContractFeeShareHolding(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractFeeShareHoldingMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * One page of the identities that hold a contract's fee shares (protocol
     * version 16 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse getContractFeeShareHolders(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractFeeShareHoldersMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * One page of the open offers of a contract's fee shares for sale, in seller
     * id order (protocol version 16 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse getContractFeeShareOffers(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractFeeShareOffersMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse getDocumentHistory(org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDocumentHistoryMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse getDocuments(org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetDocumentsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse getIdentityByPublicKeyHash(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityByPublicKeyHashMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse getIdentityByNonUniquePublicKeyHash(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityByNonUniquePublicKeyHashMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse waitForStateTransitionResult(org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getWaitForStateTransitionResultMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * What the node answering knows of a state transition, by hash, without
     * waiting: committed, in its mempool, or unknown to it. Unproved and per node
     * (protocol version 15 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse getRecentStateTransitionStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetRecentStateTransitionStatusMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Consensus params fetched via Tenderdash RPC
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse getConsensusParams(org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetConsensusParamsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse getProtocolVersionUpgradeState(org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetProtocolVersionUpgradeStateMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse getProtocolVersionUpgradeVoteStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetProtocolVersionUpgradeVoteStatusMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse getEpochsInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetEpochsInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse getFinalizedEpochInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetFinalizedEpochInfosMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * What votes are currently happening for a specific contested index
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse getContestedResources(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContestedResourcesMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * What's the state of a contested resource vote? (ie who is winning?)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse getContestedResourceVoteState(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContestedResourceVoteStateMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * Who voted for a contested resource to go to a specific identity?
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse getContestedResourceVotersForIdentity(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContestedResourceVotersForIdentityMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * How did an identity vote?
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse getContestedResourceIdentityVotes(org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContestedResourceIdentityVotesMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * What vote polls will end soon?
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse getVotePollsByEndDate(org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetVotePollsByEndDateMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * Where is a yes/no vote poll: open, or finished with what result, and its
     * tallies (protocol version 15 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse getYesNoVotePollState(org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetYesNoVotePollStateMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * How did a masternode answer a yes/no vote poll? (protocol version 15 and
     * later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse getMasternodeYesNoVote(org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetMasternodeYesNoVoteMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * Where does each emergency switch stand: how many evonodes have it flipped,
     * until when the feature it gates is paused, and whether the feature is off
     * (protocol version 16 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse getEmergencySwitches(org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetEmergencySwitchesMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * Which evonodes voted on an emergency switch, and how? (protocol version 16
     * and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse getEmergencySwitchFlips(org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetEmergencySwitchFlipsMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * What is kept about contracts with code: their versions and modules, the
     * credits they hold, their receipts and scheduled calls, and the polls of the
     * evonodes about them (protocol version 17 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse getContractExecution(org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetContractExecutionMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse getPrefundedSpecializedBalance(org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetPrefundedSpecializedBalanceMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse getTotalCreditsInPlatform(org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTotalCreditsInPlatformMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse getPathElements(org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetPathElementsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse getStatus(org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetStatusMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse getCurrentQuorumsInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetCurrentQuorumsInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse getIdentityTokenBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityTokenBalancesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse getIdentitiesTokenBalances(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentitiesTokenBalancesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse getIdentityTokenInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentityTokenInfosMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse getIdentitiesTokenInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetIdentitiesTokenInfosMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse getTokenStatuses(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTokenStatusesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse getTokenDirectPurchasePrices(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTokenDirectPurchasePricesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse getTokenContractInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTokenContractInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse getTokenPreProgrammedDistributions(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTokenPreProgrammedDistributionsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse getTokenPerpetualDistributionLastClaim(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTokenPerpetualDistributionLastClaimMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse getTokenTotalSupply(org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetTokenTotalSupplyMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse getGroupInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetGroupInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse getGroupInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetGroupInfosMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse getGroupActions(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetGroupActionsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse getGroupActionSigners(org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetGroupActionSignersMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse getAddressInfo(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetAddressInfoMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse getAddressesInfos(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetAddressesInfosMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * The public key each of some P2PQKH platform addresses has stored, so a
     * spend can carry a short witness (protocol version 16 and later)
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse getAddressesPublicKeys(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetAddressesPublicKeysMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse getAddressesTrunkState(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetAddressesTrunkStateMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse getAddressesBranchState(org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetAddressesBranchStateMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse getRecentAddressBalanceChanges(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetRecentAddressBalanceChangesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse getRecentCompactedAddressBalanceChanges(org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetRecentCompactedAddressBalanceChangesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse getShieldedEncryptedNotes(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetShieldedEncryptedNotesMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse getShieldedAnchors(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetShieldedAnchorsMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse getMostRecentShieldedAnchor(org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetMostRecentShieldedAnchorMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse getShieldedPoolState(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetShieldedPoolStateMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse getShieldedNotesCount(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetShieldedNotesCountMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse getShieldedNullifiers(org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetShieldedNullifiersMethod(), getCallOptions(), request);
    }

    /**
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse getPrivateDocumentEntries(org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetPrivateDocumentEntriesMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * The state transitions one owner has in the Tenderdash block at a height.
     * DAPI answers it from Tenderdash. Without `prove` the client trusts the node.
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse getOwnerTransactionsInBlock(org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetOwnerTransactionsInBlockMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * Up to 10 consecutive Tenderdash blocks. DAPI answers it from Tenderdash; without
     * `prove` the client trusts the node. This is for looking blocks up, not for
     * syncing a chain: the gateway allows each IP very few of these requests.
     * </pre>
     */
    public org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse getBlocks(org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest request) {
      return io.grpc.stub.ClientCalls.blockingUnaryCall(
          getChannel(), getGetBlocksMethod(), getCallOptions(), request);
    }

    /**
     * <pre>
     * Streams every committed, successfully executed state transition that matches
     * one of the request's filters, block by block, from a chosen height onward.
     * Served by DAPI from the Tenderdash block store; see
     * `SubscribeToEventsResponse` for the stream contract.
     * </pre>
     */
    public java.util.Iterator<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse> subscribeToEvents(
        org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest request) {
      return io.grpc.stub.ClientCalls.blockingServerStreamingCall(
          getChannel(), getSubscribeToEventsMethod(), getCallOptions(), request);
    }
  }

  /**
   */
  public static final class PlatformFutureStub extends io.grpc.stub.AbstractFutureStub<PlatformFutureStub> {
    private PlatformFutureStub(
        io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
      super(channel, callOptions);
    }

    @java.lang.Override
    protected PlatformFutureStub build(
        io.grpc.Channel channel, io.grpc.CallOptions callOptions) {
      return new PlatformFutureStub(channel, callOptions);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Write-only endpoint, not a query
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse> broadcastStateTransition(
        org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getBroadcastStateTransitionMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse> getIdentity(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse> getIdentityKeys(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityKeysMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse> getIdentitiesContractKeys(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentitiesContractKeysMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse> getIdentityNonce(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityNonceMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse> getIdentityContractNonce(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityContractNonceMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse> getIdentityKeysRemainingBudgets(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityKeysRemainingBudgetsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse> getIdentityBalance(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityBalanceMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse> getIdentitiesBalances(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentitiesBalancesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse> getIdentityBalanceAndRevision(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityBalanceAndRevisionMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getEvonodesProposedEpochBlocksByIds(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetEvonodesProposedEpochBlocksByIdsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse> getEvonodesProposedEpochBlocksByRange(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetEvonodesProposedEpochBlocksByRangeMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse> getDataContract(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDataContractMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse> getDataContractHistory(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDataContractHistoryMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse> getDataContractsLatestVersions(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDataContractsLatestVersionsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse> getAssetLockOutpointInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetAssetLockOutpointInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getDataContracts(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDataContractsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse> getDataContractsByRange(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDataContractsByRangeMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse> getContractGroupInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractGroupInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse> getContractGroupMembers(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractGroupMembersMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse> getContractGroupsForContract(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractGroupsForContractMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse> getContractModerationStatus(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractModerationStatusMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse> getContractModerationEntries(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractModerationEntriesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse> getContractDocumentRemovals(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractDocumentRemovalsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse> getContractTeamActions(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractTeamActionsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse> getContractTeamActionSigners(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractTeamActionSignersMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse> getContractModerationActionCounts(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractModerationActionCountsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse> getContractFeePots(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractFeePotsMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * What one identity holds of a contract's fee shares, with the owner fee pot
     * and what was paid out of it, which say what the holding is owed (protocol
     * version 16 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse> getContractFeeShareHolding(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractFeeShareHoldingMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * One page of the identities that hold a contract's fee shares (protocol
     * version 16 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse> getContractFeeShareHolders(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractFeeShareHoldersMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * One page of the open offers of a contract's fee shares for sale, in seller
     * id order (protocol version 16 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse> getContractFeeShareOffers(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractFeeShareOffersMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse> getDocumentHistory(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDocumentHistoryMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse> getDocuments(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetDocumentsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse> getIdentityByPublicKeyHash(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityByPublicKeyHashMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse> getIdentityByNonUniquePublicKeyHash(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityByNonUniquePublicKeyHashMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse> waitForStateTransitionResult(
        org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getWaitForStateTransitionResultMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * What the node answering knows of a state transition, by hash, without
     * waiting: committed, in its mempool, or unknown to it. Unproved and per node
     * (protocol version 15 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse> getRecentStateTransitionStatus(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetRecentStateTransitionStatusMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * &#64;sdk-ignore: Consensus params fetched via Tenderdash RPC
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse> getConsensusParams(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetConsensusParamsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse> getProtocolVersionUpgradeState(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetProtocolVersionUpgradeStateMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse> getProtocolVersionUpgradeVoteStatus(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetProtocolVersionUpgradeVoteStatusMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse> getEpochsInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetEpochsInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse> getFinalizedEpochInfos(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetFinalizedEpochInfosMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * What votes are currently happening for a specific contested index
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse> getContestedResources(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContestedResourcesMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * What's the state of a contested resource vote? (ie who is winning?)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse> getContestedResourceVoteState(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContestedResourceVoteStateMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * Who voted for a contested resource to go to a specific identity?
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse> getContestedResourceVotersForIdentity(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContestedResourceVotersForIdentityMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * How did an identity vote?
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse> getContestedResourceIdentityVotes(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContestedResourceIdentityVotesMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * What vote polls will end soon?
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse> getVotePollsByEndDate(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetVotePollsByEndDateMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * Where is a yes/no vote poll: open, or finished with what result, and its
     * tallies (protocol version 15 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse> getYesNoVotePollState(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetYesNoVotePollStateMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * How did a masternode answer a yes/no vote poll? (protocol version 15 and
     * later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse> getMasternodeYesNoVote(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetMasternodeYesNoVoteMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * Where does each emergency switch stand: how many evonodes have it flipped,
     * until when the feature it gates is paused, and whether the feature is off
     * (protocol version 16 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse> getEmergencySwitches(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetEmergencySwitchesMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * Which evonodes voted on an emergency switch, and how? (protocol version 16
     * and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse> getEmergencySwitchFlips(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetEmergencySwitchFlipsMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * What is kept about contracts with code: their versions and modules, the
     * credits they hold, their receipts and scheduled calls, and the polls of the
     * evonodes about them (protocol version 17 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse> getContractExecution(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetContractExecutionMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse> getPrefundedSpecializedBalance(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetPrefundedSpecializedBalanceMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse> getTotalCreditsInPlatform(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTotalCreditsInPlatformMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse> getPathElements(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetPathElementsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse> getStatus(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetStatusMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse> getCurrentQuorumsInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetCurrentQuorumsInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse> getIdentityTokenBalances(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityTokenBalancesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse> getIdentitiesTokenBalances(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentitiesTokenBalancesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse> getIdentityTokenInfos(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentityTokenInfosMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse> getIdentitiesTokenInfos(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetIdentitiesTokenInfosMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse> getTokenStatuses(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTokenStatusesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse> getTokenDirectPurchasePrices(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTokenDirectPurchasePricesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse> getTokenContractInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTokenContractInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse> getTokenPreProgrammedDistributions(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTokenPreProgrammedDistributionsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse> getTokenPerpetualDistributionLastClaim(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTokenPerpetualDistributionLastClaimMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse> getTokenTotalSupply(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetTokenTotalSupplyMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse> getGroupInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetGroupInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse> getGroupInfos(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetGroupInfosMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse> getGroupActions(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetGroupActionsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse> getGroupActionSigners(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetGroupActionSignersMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse> getAddressInfo(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetAddressInfoMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse> getAddressesInfos(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetAddressesInfosMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * The public key each of some P2PQKH platform addresses has stored, so a
     * spend can carry a short witness (protocol version 16 and later)
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse> getAddressesPublicKeys(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetAddressesPublicKeysMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse> getAddressesTrunkState(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetAddressesTrunkStateMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse> getAddressesBranchState(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetAddressesBranchStateMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse> getRecentAddressBalanceChanges(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetRecentAddressBalanceChangesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse> getRecentCompactedAddressBalanceChanges(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetRecentCompactedAddressBalanceChangesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse> getShieldedEncryptedNotes(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetShieldedEncryptedNotesMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse> getShieldedAnchors(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetShieldedAnchorsMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse> getMostRecentShieldedAnchor(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetMostRecentShieldedAnchorMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse> getShieldedPoolState(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetShieldedPoolStateMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse> getShieldedNotesCount(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetShieldedNotesCountMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse> getShieldedNullifiers(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetShieldedNullifiersMethod(), getCallOptions()), request);
    }

    /**
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse> getPrivateDocumentEntries(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetPrivateDocumentEntriesMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * The state transitions one owner has in the Tenderdash block at a height.
     * DAPI answers it from Tenderdash. Without `prove` the client trusts the node.
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse> getOwnerTransactionsInBlock(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetOwnerTransactionsInBlockMethod(), getCallOptions()), request);
    }

    /**
     * <pre>
     * Up to 10 consecutive Tenderdash blocks. DAPI answers it from Tenderdash; without
     * `prove` the client trusts the node. This is for looking blocks up, not for
     * syncing a chain: the gateway allows each IP very few of these requests.
     * </pre>
     */
    public com.google.common.util.concurrent.ListenableFuture<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse> getBlocks(
        org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest request) {
      return io.grpc.stub.ClientCalls.futureUnaryCall(
          getChannel().newCall(getGetBlocksMethod(), getCallOptions()), request);
    }
  }

  private static final int METHODID_BROADCAST_STATE_TRANSITION = 0;
  private static final int METHODID_GET_IDENTITY = 1;
  private static final int METHODID_GET_IDENTITY_KEYS = 2;
  private static final int METHODID_GET_IDENTITIES_CONTRACT_KEYS = 3;
  private static final int METHODID_GET_IDENTITY_NONCE = 4;
  private static final int METHODID_GET_IDENTITY_CONTRACT_NONCE = 5;
  private static final int METHODID_GET_IDENTITY_KEYS_REMAINING_BUDGETS = 6;
  private static final int METHODID_GET_IDENTITY_BALANCE = 7;
  private static final int METHODID_GET_IDENTITIES_BALANCES = 8;
  private static final int METHODID_GET_IDENTITY_BALANCE_AND_REVISION = 9;
  private static final int METHODID_GET_EVONODES_PROPOSED_EPOCH_BLOCKS_BY_IDS = 10;
  private static final int METHODID_GET_EVONODES_PROPOSED_EPOCH_BLOCKS_BY_RANGE = 11;
  private static final int METHODID_GET_DATA_CONTRACT = 12;
  private static final int METHODID_GET_DATA_CONTRACT_HISTORY = 13;
  private static final int METHODID_GET_DATA_CONTRACTS_LATEST_VERSIONS = 14;
  private static final int METHODID_GET_ASSET_LOCK_OUTPOINT_INFO = 15;
  private static final int METHODID_GET_DATA_CONTRACTS = 16;
  private static final int METHODID_GET_DATA_CONTRACTS_BY_RANGE = 17;
  private static final int METHODID_GET_CONTRACT_GROUP_INFO = 18;
  private static final int METHODID_GET_CONTRACT_GROUP_MEMBERS = 19;
  private static final int METHODID_GET_CONTRACT_GROUPS_FOR_CONTRACT = 20;
  private static final int METHODID_GET_CONTRACT_MODERATION_STATUS = 21;
  private static final int METHODID_GET_CONTRACT_MODERATION_ENTRIES = 22;
  private static final int METHODID_GET_CONTRACT_DOCUMENT_REMOVALS = 23;
  private static final int METHODID_GET_CONTRACT_TEAM_ACTIONS = 24;
  private static final int METHODID_GET_CONTRACT_TEAM_ACTION_SIGNERS = 25;
  private static final int METHODID_GET_CONTRACT_MODERATION_ACTION_COUNTS = 26;
  private static final int METHODID_GET_CONTRACT_FEE_POTS = 27;
  private static final int METHODID_GET_CONTRACT_FEE_SHARE_HOLDING = 28;
  private static final int METHODID_GET_CONTRACT_FEE_SHARE_HOLDERS = 29;
  private static final int METHODID_GET_CONTRACT_FEE_SHARE_OFFERS = 30;
  private static final int METHODID_GET_DOCUMENT_HISTORY = 31;
  private static final int METHODID_GET_DOCUMENTS = 32;
  private static final int METHODID_GET_IDENTITY_BY_PUBLIC_KEY_HASH = 33;
  private static final int METHODID_GET_IDENTITY_BY_NON_UNIQUE_PUBLIC_KEY_HASH = 34;
  private static final int METHODID_WAIT_FOR_STATE_TRANSITION_RESULT = 35;
  private static final int METHODID_GET_RECENT_STATE_TRANSITION_STATUS = 36;
  private static final int METHODID_GET_CONSENSUS_PARAMS = 37;
  private static final int METHODID_GET_PROTOCOL_VERSION_UPGRADE_STATE = 38;
  private static final int METHODID_GET_PROTOCOL_VERSION_UPGRADE_VOTE_STATUS = 39;
  private static final int METHODID_GET_EPOCHS_INFO = 40;
  private static final int METHODID_GET_FINALIZED_EPOCH_INFOS = 41;
  private static final int METHODID_GET_CONTESTED_RESOURCES = 42;
  private static final int METHODID_GET_CONTESTED_RESOURCE_VOTE_STATE = 43;
  private static final int METHODID_GET_CONTESTED_RESOURCE_VOTERS_FOR_IDENTITY = 44;
  private static final int METHODID_GET_CONTESTED_RESOURCE_IDENTITY_VOTES = 45;
  private static final int METHODID_GET_VOTE_POLLS_BY_END_DATE = 46;
  private static final int METHODID_GET_YES_NO_VOTE_POLL_STATE = 47;
  private static final int METHODID_GET_MASTERNODE_YES_NO_VOTE = 48;
  private static final int METHODID_GET_EMERGENCY_SWITCHES = 49;
  private static final int METHODID_GET_EMERGENCY_SWITCH_FLIPS = 50;
  private static final int METHODID_GET_CONTRACT_EXECUTION = 51;
  private static final int METHODID_GET_PREFUNDED_SPECIALIZED_BALANCE = 52;
  private static final int METHODID_GET_TOTAL_CREDITS_IN_PLATFORM = 53;
  private static final int METHODID_GET_PATH_ELEMENTS = 54;
  private static final int METHODID_GET_STATUS = 55;
  private static final int METHODID_GET_CURRENT_QUORUMS_INFO = 56;
  private static final int METHODID_GET_IDENTITY_TOKEN_BALANCES = 57;
  private static final int METHODID_GET_IDENTITIES_TOKEN_BALANCES = 58;
  private static final int METHODID_GET_IDENTITY_TOKEN_INFOS = 59;
  private static final int METHODID_GET_IDENTITIES_TOKEN_INFOS = 60;
  private static final int METHODID_GET_TOKEN_STATUSES = 61;
  private static final int METHODID_GET_TOKEN_DIRECT_PURCHASE_PRICES = 62;
  private static final int METHODID_GET_TOKEN_CONTRACT_INFO = 63;
  private static final int METHODID_GET_TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS = 64;
  private static final int METHODID_GET_TOKEN_PERPETUAL_DISTRIBUTION_LAST_CLAIM = 65;
  private static final int METHODID_GET_TOKEN_TOTAL_SUPPLY = 66;
  private static final int METHODID_GET_GROUP_INFO = 67;
  private static final int METHODID_GET_GROUP_INFOS = 68;
  private static final int METHODID_GET_GROUP_ACTIONS = 69;
  private static final int METHODID_GET_GROUP_ACTION_SIGNERS = 70;
  private static final int METHODID_GET_ADDRESS_INFO = 71;
  private static final int METHODID_GET_ADDRESSES_INFOS = 72;
  private static final int METHODID_GET_ADDRESSES_PUBLIC_KEYS = 73;
  private static final int METHODID_GET_ADDRESSES_TRUNK_STATE = 74;
  private static final int METHODID_GET_ADDRESSES_BRANCH_STATE = 75;
  private static final int METHODID_GET_RECENT_ADDRESS_BALANCE_CHANGES = 76;
  private static final int METHODID_GET_RECENT_COMPACTED_ADDRESS_BALANCE_CHANGES = 77;
  private static final int METHODID_GET_SHIELDED_ENCRYPTED_NOTES = 78;
  private static final int METHODID_GET_SHIELDED_ANCHORS = 79;
  private static final int METHODID_GET_MOST_RECENT_SHIELDED_ANCHOR = 80;
  private static final int METHODID_GET_SHIELDED_POOL_STATE = 81;
  private static final int METHODID_GET_SHIELDED_NOTES_COUNT = 82;
  private static final int METHODID_GET_SHIELDED_NULLIFIERS = 83;
  private static final int METHODID_GET_PRIVATE_DOCUMENT_ENTRIES = 84;
  private static final int METHODID_GET_OWNER_TRANSACTIONS_IN_BLOCK = 85;
  private static final int METHODID_GET_BLOCKS = 86;
  private static final int METHODID_SUBSCRIBE_TO_EVENTS = 87;

  private static final class MethodHandlers<Req, Resp> implements
      io.grpc.stub.ServerCalls.UnaryMethod<Req, Resp>,
      io.grpc.stub.ServerCalls.ServerStreamingMethod<Req, Resp>,
      io.grpc.stub.ServerCalls.ClientStreamingMethod<Req, Resp>,
      io.grpc.stub.ServerCalls.BidiStreamingMethod<Req, Resp> {
    private final PlatformImplBase serviceImpl;
    private final int methodId;

    MethodHandlers(PlatformImplBase serviceImpl, int methodId) {
      this.serviceImpl = serviceImpl;
      this.methodId = methodId;
    }

    @java.lang.Override
    @java.lang.SuppressWarnings("unchecked")
    public void invoke(Req request, io.grpc.stub.StreamObserver<Resp> responseObserver) {
      switch (methodId) {
        case METHODID_BROADCAST_STATE_TRANSITION:
          serviceImpl.broadcastStateTransition((org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.BroadcastStateTransitionResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY:
          serviceImpl.getIdentity((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_KEYS:
          serviceImpl.getIdentityKeys((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITIES_CONTRACT_KEYS:
          serviceImpl.getIdentitiesContractKeys((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesContractKeysResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_NONCE:
          serviceImpl.getIdentityNonce((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityNonceResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_CONTRACT_NONCE:
          serviceImpl.getIdentityContractNonce((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityContractNonceResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_KEYS_REMAINING_BUDGETS:
          serviceImpl.getIdentityKeysRemainingBudgets((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityKeysRemainingBudgetsResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_BALANCE:
          serviceImpl.getIdentityBalance((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITIES_BALANCES:
          serviceImpl.getIdentitiesBalances((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesBalancesResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_BALANCE_AND_REVISION:
          serviceImpl.getIdentityBalanceAndRevision((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityBalanceAndRevisionResponse>) responseObserver);
          break;
        case METHODID_GET_EVONODES_PROPOSED_EPOCH_BLOCKS_BY_IDS:
          serviceImpl.getEvonodesProposedEpochBlocksByIds((org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByIdsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse>) responseObserver);
          break;
        case METHODID_GET_EVONODES_PROPOSED_EPOCH_BLOCKS_BY_RANGE:
          serviceImpl.getEvonodesProposedEpochBlocksByRange((org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksByRangeRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEvonodesProposedEpochBlocksResponse>) responseObserver);
          break;
        case METHODID_GET_DATA_CONTRACT:
          serviceImpl.getDataContract((org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractResponse>) responseObserver);
          break;
        case METHODID_GET_DATA_CONTRACT_HISTORY:
          serviceImpl.getDataContractHistory((org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractHistoryResponse>) responseObserver);
          break;
        case METHODID_GET_DATA_CONTRACTS_LATEST_VERSIONS:
          serviceImpl.getDataContractsLatestVersions((org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsLatestVersionsResponse>) responseObserver);
          break;
        case METHODID_GET_ASSET_LOCK_OUTPOINT_INFO:
          serviceImpl.getAssetLockOutpointInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAssetLockOutpointInfoResponse>) responseObserver);
          break;
        case METHODID_GET_DATA_CONTRACTS:
          serviceImpl.getDataContracts((org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse>) responseObserver);
          break;
        case METHODID_GET_DATA_CONTRACTS_BY_RANGE:
          serviceImpl.getDataContractsByRange((org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsByRangeRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDataContractsResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_GROUP_INFO:
          serviceImpl.getContractGroupInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupInfoResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_GROUP_MEMBERS:
          serviceImpl.getContractGroupMembers((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupMembersResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_GROUPS_FOR_CONTRACT:
          serviceImpl.getContractGroupsForContract((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractGroupsForContractResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_MODERATION_STATUS:
          serviceImpl.getContractModerationStatus((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationStatusResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_MODERATION_ENTRIES:
          serviceImpl.getContractModerationEntries((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationEntriesResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_DOCUMENT_REMOVALS:
          serviceImpl.getContractDocumentRemovals((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractDocumentRemovalsResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_TEAM_ACTIONS:
          serviceImpl.getContractTeamActions((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionsResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_TEAM_ACTION_SIGNERS:
          serviceImpl.getContractTeamActionSigners((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractTeamActionSignersResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_MODERATION_ACTION_COUNTS:
          serviceImpl.getContractModerationActionCounts((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractModerationActionCountsResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_FEE_POTS:
          serviceImpl.getContractFeePots((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeePotsResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_FEE_SHARE_HOLDING:
          serviceImpl.getContractFeeShareHolding((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldingResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_FEE_SHARE_HOLDERS:
          serviceImpl.getContractFeeShareHolders((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareHoldersResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_FEE_SHARE_OFFERS:
          serviceImpl.getContractFeeShareOffers((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractFeeShareOffersResponse>) responseObserver);
          break;
        case METHODID_GET_DOCUMENT_HISTORY:
          serviceImpl.getDocumentHistory((org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentHistoryResponse>) responseObserver);
          break;
        case METHODID_GET_DOCUMENTS:
          serviceImpl.getDocuments((org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetDocumentsResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_BY_PUBLIC_KEY_HASH:
          serviceImpl.getIdentityByPublicKeyHash((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByPublicKeyHashResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_BY_NON_UNIQUE_PUBLIC_KEY_HASH:
          serviceImpl.getIdentityByNonUniquePublicKeyHash((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityByNonUniquePublicKeyHashResponse>) responseObserver);
          break;
        case METHODID_WAIT_FOR_STATE_TRANSITION_RESULT:
          serviceImpl.waitForStateTransitionResult((org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.WaitForStateTransitionResultResponse>) responseObserver);
          break;
        case METHODID_GET_RECENT_STATE_TRANSITION_STATUS:
          serviceImpl.getRecentStateTransitionStatus((org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentStateTransitionStatusResponse>) responseObserver);
          break;
        case METHODID_GET_CONSENSUS_PARAMS:
          serviceImpl.getConsensusParams((org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetConsensusParamsResponse>) responseObserver);
          break;
        case METHODID_GET_PROTOCOL_VERSION_UPGRADE_STATE:
          serviceImpl.getProtocolVersionUpgradeState((org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeStateResponse>) responseObserver);
          break;
        case METHODID_GET_PROTOCOL_VERSION_UPGRADE_VOTE_STATUS:
          serviceImpl.getProtocolVersionUpgradeVoteStatus((org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetProtocolVersionUpgradeVoteStatusResponse>) responseObserver);
          break;
        case METHODID_GET_EPOCHS_INFO:
          serviceImpl.getEpochsInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEpochsInfoResponse>) responseObserver);
          break;
        case METHODID_GET_FINALIZED_EPOCH_INFOS:
          serviceImpl.getFinalizedEpochInfos((org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetFinalizedEpochInfosResponse>) responseObserver);
          break;
        case METHODID_GET_CONTESTED_RESOURCES:
          serviceImpl.getContestedResources((org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourcesResponse>) responseObserver);
          break;
        case METHODID_GET_CONTESTED_RESOURCE_VOTE_STATE:
          serviceImpl.getContestedResourceVoteState((org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVoteStateResponse>) responseObserver);
          break;
        case METHODID_GET_CONTESTED_RESOURCE_VOTERS_FOR_IDENTITY:
          serviceImpl.getContestedResourceVotersForIdentity((org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceVotersForIdentityResponse>) responseObserver);
          break;
        case METHODID_GET_CONTESTED_RESOURCE_IDENTITY_VOTES:
          serviceImpl.getContestedResourceIdentityVotes((org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContestedResourceIdentityVotesResponse>) responseObserver);
          break;
        case METHODID_GET_VOTE_POLLS_BY_END_DATE:
          serviceImpl.getVotePollsByEndDate((org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetVotePollsByEndDateResponse>) responseObserver);
          break;
        case METHODID_GET_YES_NO_VOTE_POLL_STATE:
          serviceImpl.getYesNoVotePollState((org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetYesNoVotePollStateResponse>) responseObserver);
          break;
        case METHODID_GET_MASTERNODE_YES_NO_VOTE:
          serviceImpl.getMasternodeYesNoVote((org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetMasternodeYesNoVoteResponse>) responseObserver);
          break;
        case METHODID_GET_EMERGENCY_SWITCHES:
          serviceImpl.getEmergencySwitches((org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchesResponse>) responseObserver);
          break;
        case METHODID_GET_EMERGENCY_SWITCH_FLIPS:
          serviceImpl.getEmergencySwitchFlips((org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetEmergencySwitchFlipsResponse>) responseObserver);
          break;
        case METHODID_GET_CONTRACT_EXECUTION:
          serviceImpl.getContractExecution((org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetContractExecutionResponse>) responseObserver);
          break;
        case METHODID_GET_PREFUNDED_SPECIALIZED_BALANCE:
          serviceImpl.getPrefundedSpecializedBalance((org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrefundedSpecializedBalanceResponse>) responseObserver);
          break;
        case METHODID_GET_TOTAL_CREDITS_IN_PLATFORM:
          serviceImpl.getTotalCreditsInPlatform((org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTotalCreditsInPlatformResponse>) responseObserver);
          break;
        case METHODID_GET_PATH_ELEMENTS:
          serviceImpl.getPathElements((org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPathElementsResponse>) responseObserver);
          break;
        case METHODID_GET_STATUS:
          serviceImpl.getStatus((org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetStatusResponse>) responseObserver);
          break;
        case METHODID_GET_CURRENT_QUORUMS_INFO:
          serviceImpl.getCurrentQuorumsInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetCurrentQuorumsInfoResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_TOKEN_BALANCES:
          serviceImpl.getIdentityTokenBalances((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenBalancesResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITIES_TOKEN_BALANCES:
          serviceImpl.getIdentitiesTokenBalances((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenBalancesResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITY_TOKEN_INFOS:
          serviceImpl.getIdentityTokenInfos((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentityTokenInfosResponse>) responseObserver);
          break;
        case METHODID_GET_IDENTITIES_TOKEN_INFOS:
          serviceImpl.getIdentitiesTokenInfos((org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetIdentitiesTokenInfosResponse>) responseObserver);
          break;
        case METHODID_GET_TOKEN_STATUSES:
          serviceImpl.getTokenStatuses((org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenStatusesResponse>) responseObserver);
          break;
        case METHODID_GET_TOKEN_DIRECT_PURCHASE_PRICES:
          serviceImpl.getTokenDirectPurchasePrices((org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenDirectPurchasePricesResponse>) responseObserver);
          break;
        case METHODID_GET_TOKEN_CONTRACT_INFO:
          serviceImpl.getTokenContractInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenContractInfoResponse>) responseObserver);
          break;
        case METHODID_GET_TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS:
          serviceImpl.getTokenPreProgrammedDistributions((org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPreProgrammedDistributionsResponse>) responseObserver);
          break;
        case METHODID_GET_TOKEN_PERPETUAL_DISTRIBUTION_LAST_CLAIM:
          serviceImpl.getTokenPerpetualDistributionLastClaim((org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenPerpetualDistributionLastClaimResponse>) responseObserver);
          break;
        case METHODID_GET_TOKEN_TOTAL_SUPPLY:
          serviceImpl.getTokenTotalSupply((org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetTokenTotalSupplyResponse>) responseObserver);
          break;
        case METHODID_GET_GROUP_INFO:
          serviceImpl.getGroupInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfoResponse>) responseObserver);
          break;
        case METHODID_GET_GROUP_INFOS:
          serviceImpl.getGroupInfos((org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupInfosResponse>) responseObserver);
          break;
        case METHODID_GET_GROUP_ACTIONS:
          serviceImpl.getGroupActions((org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionsResponse>) responseObserver);
          break;
        case METHODID_GET_GROUP_ACTION_SIGNERS:
          serviceImpl.getGroupActionSigners((org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetGroupActionSignersResponse>) responseObserver);
          break;
        case METHODID_GET_ADDRESS_INFO:
          serviceImpl.getAddressInfo((org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressInfoResponse>) responseObserver);
          break;
        case METHODID_GET_ADDRESSES_INFOS:
          serviceImpl.getAddressesInfos((org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesInfosResponse>) responseObserver);
          break;
        case METHODID_GET_ADDRESSES_PUBLIC_KEYS:
          serviceImpl.getAddressesPublicKeys((org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesPublicKeysResponse>) responseObserver);
          break;
        case METHODID_GET_ADDRESSES_TRUNK_STATE:
          serviceImpl.getAddressesTrunkState((org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesTrunkStateResponse>) responseObserver);
          break;
        case METHODID_GET_ADDRESSES_BRANCH_STATE:
          serviceImpl.getAddressesBranchState((org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetAddressesBranchStateResponse>) responseObserver);
          break;
        case METHODID_GET_RECENT_ADDRESS_BALANCE_CHANGES:
          serviceImpl.getRecentAddressBalanceChanges((org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentAddressBalanceChangesResponse>) responseObserver);
          break;
        case METHODID_GET_RECENT_COMPACTED_ADDRESS_BALANCE_CHANGES:
          serviceImpl.getRecentCompactedAddressBalanceChanges((org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetRecentCompactedAddressBalanceChangesResponse>) responseObserver);
          break;
        case METHODID_GET_SHIELDED_ENCRYPTED_NOTES:
          serviceImpl.getShieldedEncryptedNotes((org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedEncryptedNotesResponse>) responseObserver);
          break;
        case METHODID_GET_SHIELDED_ANCHORS:
          serviceImpl.getShieldedAnchors((org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedAnchorsResponse>) responseObserver);
          break;
        case METHODID_GET_MOST_RECENT_SHIELDED_ANCHOR:
          serviceImpl.getMostRecentShieldedAnchor((org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetMostRecentShieldedAnchorResponse>) responseObserver);
          break;
        case METHODID_GET_SHIELDED_POOL_STATE:
          serviceImpl.getShieldedPoolState((org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedPoolStateResponse>) responseObserver);
          break;
        case METHODID_GET_SHIELDED_NOTES_COUNT:
          serviceImpl.getShieldedNotesCount((org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNotesCountResponse>) responseObserver);
          break;
        case METHODID_GET_SHIELDED_NULLIFIERS:
          serviceImpl.getShieldedNullifiers((org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetShieldedNullifiersResponse>) responseObserver);
          break;
        case METHODID_GET_PRIVATE_DOCUMENT_ENTRIES:
          serviceImpl.getPrivateDocumentEntries((org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetPrivateDocumentEntriesResponse>) responseObserver);
          break;
        case METHODID_GET_OWNER_TRANSACTIONS_IN_BLOCK:
          serviceImpl.getOwnerTransactionsInBlock((org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetOwnerTransactionsInBlockResponse>) responseObserver);
          break;
        case METHODID_GET_BLOCKS:
          serviceImpl.getBlocks((org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.GetBlocksResponse>) responseObserver);
          break;
        case METHODID_SUBSCRIBE_TO_EVENTS:
          serviceImpl.subscribeToEvents((org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsRequest) request,
              (io.grpc.stub.StreamObserver<org.dash.platform.dapi.v0.PlatformOuterClass.SubscribeToEventsResponse>) responseObserver);
          break;
        default:
          throw new AssertionError();
      }
    }

    @java.lang.Override
    @java.lang.SuppressWarnings("unchecked")
    public io.grpc.stub.StreamObserver<Req> invoke(
        io.grpc.stub.StreamObserver<Resp> responseObserver) {
      switch (methodId) {
        default:
          throw new AssertionError();
      }
    }
  }

  private static abstract class PlatformBaseDescriptorSupplier
      implements io.grpc.protobuf.ProtoFileDescriptorSupplier, io.grpc.protobuf.ProtoServiceDescriptorSupplier {
    PlatformBaseDescriptorSupplier() {}

    @java.lang.Override
    public com.google.protobuf.Descriptors.FileDescriptor getFileDescriptor() {
      return org.dash.platform.dapi.v0.PlatformOuterClass.getDescriptor();
    }

    @java.lang.Override
    public com.google.protobuf.Descriptors.ServiceDescriptor getServiceDescriptor() {
      return getFileDescriptor().findServiceByName("Platform");
    }
  }

  private static final class PlatformFileDescriptorSupplier
      extends PlatformBaseDescriptorSupplier {
    PlatformFileDescriptorSupplier() {}
  }

  private static final class PlatformMethodDescriptorSupplier
      extends PlatformBaseDescriptorSupplier
      implements io.grpc.protobuf.ProtoMethodDescriptorSupplier {
    private final String methodName;

    PlatformMethodDescriptorSupplier(String methodName) {
      this.methodName = methodName;
    }

    @java.lang.Override
    public com.google.protobuf.Descriptors.MethodDescriptor getMethodDescriptor() {
      return getServiceDescriptor().findMethodByName(methodName);
    }
  }

  private static volatile io.grpc.ServiceDescriptor serviceDescriptor;

  public static io.grpc.ServiceDescriptor getServiceDescriptor() {
    io.grpc.ServiceDescriptor result = serviceDescriptor;
    if (result == null) {
      synchronized (PlatformGrpc.class) {
        result = serviceDescriptor;
        if (result == null) {
          serviceDescriptor = result = io.grpc.ServiceDescriptor.newBuilder(SERVICE_NAME)
              .setSchemaDescriptor(new PlatformFileDescriptorSupplier())
              .addMethod(getBroadcastStateTransitionMethod())
              .addMethod(getGetIdentityMethod())
              .addMethod(getGetIdentityKeysMethod())
              .addMethod(getGetIdentitiesContractKeysMethod())
              .addMethod(getGetIdentityNonceMethod())
              .addMethod(getGetIdentityContractNonceMethod())
              .addMethod(getGetIdentityKeysRemainingBudgetsMethod())
              .addMethod(getGetIdentityBalanceMethod())
              .addMethod(getGetIdentitiesBalancesMethod())
              .addMethod(getGetIdentityBalanceAndRevisionMethod())
              .addMethod(getGetEvonodesProposedEpochBlocksByIdsMethod())
              .addMethod(getGetEvonodesProposedEpochBlocksByRangeMethod())
              .addMethod(getGetDataContractMethod())
              .addMethod(getGetDataContractHistoryMethod())
              .addMethod(getGetDataContractsLatestVersionsMethod())
              .addMethod(getGetAssetLockOutpointInfoMethod())
              .addMethod(getGetDataContractsMethod())
              .addMethod(getGetDataContractsByRangeMethod())
              .addMethod(getGetContractGroupInfoMethod())
              .addMethod(getGetContractGroupMembersMethod())
              .addMethod(getGetContractGroupsForContractMethod())
              .addMethod(getGetContractModerationStatusMethod())
              .addMethod(getGetContractModerationEntriesMethod())
              .addMethod(getGetContractDocumentRemovalsMethod())
              .addMethod(getGetContractTeamActionsMethod())
              .addMethod(getGetContractTeamActionSignersMethod())
              .addMethod(getGetContractModerationActionCountsMethod())
              .addMethod(getGetContractFeePotsMethod())
              .addMethod(getGetContractFeeShareHoldingMethod())
              .addMethod(getGetContractFeeShareHoldersMethod())
              .addMethod(getGetContractFeeShareOffersMethod())
              .addMethod(getGetDocumentHistoryMethod())
              .addMethod(getGetDocumentsMethod())
              .addMethod(getGetIdentityByPublicKeyHashMethod())
              .addMethod(getGetIdentityByNonUniquePublicKeyHashMethod())
              .addMethod(getWaitForStateTransitionResultMethod())
              .addMethod(getGetRecentStateTransitionStatusMethod())
              .addMethod(getGetConsensusParamsMethod())
              .addMethod(getGetProtocolVersionUpgradeStateMethod())
              .addMethod(getGetProtocolVersionUpgradeVoteStatusMethod())
              .addMethod(getGetEpochsInfoMethod())
              .addMethod(getGetFinalizedEpochInfosMethod())
              .addMethod(getGetContestedResourcesMethod())
              .addMethod(getGetContestedResourceVoteStateMethod())
              .addMethod(getGetContestedResourceVotersForIdentityMethod())
              .addMethod(getGetContestedResourceIdentityVotesMethod())
              .addMethod(getGetVotePollsByEndDateMethod())
              .addMethod(getGetYesNoVotePollStateMethod())
              .addMethod(getGetMasternodeYesNoVoteMethod())
              .addMethod(getGetEmergencySwitchesMethod())
              .addMethod(getGetEmergencySwitchFlipsMethod())
              .addMethod(getGetContractExecutionMethod())
              .addMethod(getGetPrefundedSpecializedBalanceMethod())
              .addMethod(getGetTotalCreditsInPlatformMethod())
              .addMethod(getGetPathElementsMethod())
              .addMethod(getGetStatusMethod())
              .addMethod(getGetCurrentQuorumsInfoMethod())
              .addMethod(getGetIdentityTokenBalancesMethod())
              .addMethod(getGetIdentitiesTokenBalancesMethod())
              .addMethod(getGetIdentityTokenInfosMethod())
              .addMethod(getGetIdentitiesTokenInfosMethod())
              .addMethod(getGetTokenStatusesMethod())
              .addMethod(getGetTokenDirectPurchasePricesMethod())
              .addMethod(getGetTokenContractInfoMethod())
              .addMethod(getGetTokenPreProgrammedDistributionsMethod())
              .addMethod(getGetTokenPerpetualDistributionLastClaimMethod())
              .addMethod(getGetTokenTotalSupplyMethod())
              .addMethod(getGetGroupInfoMethod())
              .addMethod(getGetGroupInfosMethod())
              .addMethod(getGetGroupActionsMethod())
              .addMethod(getGetGroupActionSignersMethod())
              .addMethod(getGetAddressInfoMethod())
              .addMethod(getGetAddressesInfosMethod())
              .addMethod(getGetAddressesPublicKeysMethod())
              .addMethod(getGetAddressesTrunkStateMethod())
              .addMethod(getGetAddressesBranchStateMethod())
              .addMethod(getGetRecentAddressBalanceChangesMethod())
              .addMethod(getGetRecentCompactedAddressBalanceChangesMethod())
              .addMethod(getGetShieldedEncryptedNotesMethod())
              .addMethod(getGetShieldedAnchorsMethod())
              .addMethod(getGetMostRecentShieldedAnchorMethod())
              .addMethod(getGetShieldedPoolStateMethod())
              .addMethod(getGetShieldedNotesCountMethod())
              .addMethod(getGetShieldedNullifiersMethod())
              .addMethod(getGetPrivateDocumentEntriesMethod())
              .addMethod(getGetOwnerTransactionsInBlockMethod())
              .addMethod(getGetBlocksMethod())
              .addMethod(getSubscribeToEventsMethod())
              .build();
        }
      }
    }
    return result;
  }
}
