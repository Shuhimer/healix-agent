# 0013. Use kubectl exec

Status: accepted

## Situation

A daemon in a cluster should not need a service, an ingress or its own
authentication.

## Decision

`kubectl exec -i` starts the bridge in the pod. Context, namespace, pod or
selector and container are explicit; a selector must match exactly one running
pod. The pod's identity is compared after every reconnection and a replacement
is announced.

## Consequences

The cluster's own rights apply. `pods/exec` is a powerful right; the example
role is limited to one namespace.
