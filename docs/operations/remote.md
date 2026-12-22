# Remote hosts

A remote is a daemon somewhere else. `healix` must be installed there; nothing
needs to be opened. Commands take `-r NAME`, and the dashboard shows all.

## SSH

```sh
healix remote add build --ssh dev@build.example.com
healix remote test build
healix attach -r build api
```

The system's `ssh` is used with your `~/.ssh/config`. The host key must be
known: connect once with `ssh` and check it. Keys with a passphrase need an
agent, because nothing can ask in the background. If `healix` is not found, set
`--executable`; for a Windows host add `--windows`. The remote daemon is not
started unless you set `--start-daemon`.

## Kubernetes

```sh
kubectl create secret generic healix-secrets --from-literal=deepseek-api-key=...
kubectl apply -f examples/kubernetes/statefulset.yaml
healix remote add cluster --selector app=healix --namespace tools --context staging
healix remote test cluster
```

Build the image with [examples/container/Dockerfile](../../examples/container/Dockerfile).
It runs `healix daemon run --foreground` as an ordinary user. Keep one replica:
one database has one daemon. People need the rights in
[access-role.yaml](../../examples/kubernetes/access-role.yaml).

A selector must match exactly one running pod, otherwise the command refuses
and lists them. If the pod is replaced, the client reconnects to the new one
and says so. With the StatefulSet the data is still there; with an `emptyDir`
the new pod has another identity and is refused until `healix remote trust`.

For attach without a selector: `--pod healix-0 --container healix`.

## When the connection breaks

Work goes on at the remote. The client reconnects with growing pauses, asks for
the events after the last one it has, and repeats a request that may have been
lost with the same id, so it is carried out once. `another daemon answers`
means that the data behind the address is not the one from before. If that is
right, run `healix remote trust NAME`.
