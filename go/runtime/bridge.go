package main

// The one-request bridge is deliberately narrower than the application: its
// scope is the selected workspace and its grant names one write for one call.
import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

func rpcError(code int, message string, id any) map[string]any {
	return map[string]any{"jsonrpc": "2.0", "id": id, "error": map[string]any{"code": code, "message": message}}
}

func bridgeDispatch(ctx context.Context, raw []byte, workspace, root, approved string) map[string]any {
	var value any
	decoder := json.NewDecoder(bytes.NewReader(raw))
	decoder.UseNumber()
	if err := decoder.Decode(&value); err != nil {
		return rpcError(-32700, "Parse error", nil)
	}
	var extra any
	if decoder.Decode(&extra) != io.EOF {
		return rpcError(-32700, "Parse error", nil)
	}
	req, ok := value.(map[string]any)
	if !ok || req == nil {
		return rpcError(-32600, "Expected a single JSON-RPC request object", nil)
	}
	id, hasID := req["id"]
	validID := id == nil
	switch value := id.(type) {
	case string:
		validID = true
	case json.Number:
		validID = !strings.ContainsAny(string(value), ".eE")
	}
	method, methodOK := req["method"].(string)
	if req["jsonrpc"] != "2.0" || !methodOK || !validID {
		return rpcError(-32600, "Invalid JSON-RPC request", nil)
	}
	// A notification never executes, even when a host write grant was supplied.
	if !hasID {
		return nil
	}
	if method != "tools.call" {
		return rpcError(-32601, "Method not found", id)
	}
	params, ok := req["params"].(map[string]any)
	if !ok {
		return rpcError(-32602, "Expected name and arguments object", id)
	}
	name, nameOK := params["name"].(string)
	args, argsOK := params["arguments"].(map[string]any)
	if !nameOK || !argsOK || args == nil {
		return rpcError(-32602, "Expected name and arguments object", id)
	}
	// File offsets expect ordinary JSON numeric values. Re-decode only args;
	// the request ID stays exact rather than passing through float64.
	encoded, _ := json.Marshal(args)
	if err := json.Unmarshal(encoded, &args); err != nil {
		return rpcError(-32602, "Invalid tool arguments", id)
	}
	result := bridgeTool(ctx, workspace, root, approved, name, args)
	return map[string]any{"jsonrpc": "2.0", "id": id, "result": result}
}

func bridgeTool(ctx context.Context, workspace, root, approved, name string, args map[string]any) toolResult {
	write := name == "write_file" || name == "edit_file" || name == "restore_checkpoint" || name == "apply_change"
	if !write && name != "read_file" && name != "list_files" && name != "search_code" && name != "list_checkpoints" && name != "list_changes" && name != "reject_change" {
		return failed(fmt.Errorf("Tool not exposed by native bridge: %s", name))
	}
	if err := noHostFlags(args); err != nil {
		return failed(err)
	}
	policy, err := persistentToolPolicyWithParams(root, name, args)
	if err != nil {
		return failed(err)
	}
	if policy == "deny" {
		return failed(errors.New("Blocked by persistent tool policy"))
	}
	granted := write && approved == name
	if policy == "ask" && !granted {
		return failed(errors.New("Tool requires explicit approval; use the interactive application"))
	}
	if write && !granted {
		return failed(errors.New("Writes require host --approve-write for this invocation"))
	}
	scope, err := newScope(workspace, nil, nil, false)
	if err != nil {
		return failed(err)
	}
	info, err := os.Stat(scope.workspace)
	if err != nil {
		return failed(err)
	}
	if !info.IsDir() {
		return failed(errors.New("workspace must be a directory"))
	}
	scope.readOnly = !granted
	if ctx.Err() != nil {
		return failed(ctx.Err())
	}
	if name == "list_checkpoints" || name == "restore_checkpoint" {
		return checkpointTool(ctx, scope, root, name, args)
	}
	if name == "list_changes" {
		return stagedList(ctx, scope, root, str(args, "session_id", ""), args["include_closed"] == true)
	}
	if name == "reject_change" {
		return stagedReject(ctx, scope, root, str(args, "change_id", ""))
	}
	if name == "apply_change" {
		store, err := openCheckpoints(root)
		if err != nil {
			return failed(err)
		}
		change, err := store.getStage(ctx, scope, str(args, "change_id", ""))
		store.Close()
		if err != nil {
			return failed(err)
		}
		policy, err := persistentToolPolicy(root, change.Source)
		if err != nil {
			return failed(err)
		}
		if policy == "deny" {
			return failed(errors.New("Blocked by persistent tool policy"))
		}
		return stagedApply(ctx, scope, root, change)
	}
	if write {
		change, err := propose(scope, name, args)
		if err != nil {
			return failed(err)
		}
		if staged, _ := stageOnly(args); staged {
			return stageRecordedChange(ctx, scope, root, "", name, change)
		}
		return applyRecordedChange(ctx, scope, root, "", name, change)
	}
	switch name {
	case "read_file":
		return fileRead(ctx, scope, args)
	case "list_files":
		return fileList(ctx, scope, args)
	default:
		return searchCode(ctx, scope, args)
	}
}

func bridgeCommand(ctx context.Context, args []string, in io.Reader, out, diagnostics io.Writer) int {
	flags := flag.NewFlagSet("bridge", flag.ContinueOnError)
	flags.SetOutput(diagnostics)
	var workspace, approved string
	flags.StringVar(&workspace, "workspace", "", "selected workspace")
	flags.StringVar(&approved, "approve-tool", "", "one explicitly approved write")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if workspace == "" || len(flags.Args()) != 0 || (approved != "" && approved != "write_file" && approved != "edit_file" && approved != "restore_checkpoint" && approved != "apply_change") {
		fmt.Fprintln(diagnostics, "bridge requires --workspace and optionally one supported --approve-tool")
		return 2
	}
	// This native mode shares the host containment handshake with app/stream.
	if err := hostBarrier(ctx, in); err != nil {
		return 2
	}
	root, err := stateRoot()
	if err != nil {
		fmt.Fprintln(diagnostics, err)
		return 1
	}
	raw, err := bufio.NewReader(io.LimitReader(in, maxMessage+1)).ReadBytes('\n')
	var response map[string]any
	if len(raw) > maxMessage {
		response = rpcError(-32600, "Request exceeds 1 MiB", nil)
	} else if err != nil && err != io.EOF {
		response = rpcError(-32700, "Parse error", nil)
	} else {
		response = bridgeDispatch(ctx, raw, workspace, root, approved)
	}
	if response == nil {
		return 0
	}
	body, err := json.Marshal(response)
	if err != nil {
		return 1
	}
	if len(body)+1 > maxMessage {
		body, _ = json.Marshal(rpcError(-32603, "Response exceeds 1 MiB", response["id"]))
	}
	n, err := out.Write(append(body, '\n'))
	if err != nil || n != len(body)+1 {
		return 1
	}
	return 0
}

// Go owns the tool grant and process lifetime, not the spatial calculation.
func solveSpatialConstraintsTool(ctx context.Context, params map[string]any) toolResult {
	if err := ctx.Err(); err != nil {
		return failed(err)
	}
	bin := sessionExportBinary()
	if bin == "" {
		return failed(errors.New("Rust spatial engine is unavailable; install the matching aria-native package"))
	}
	bin, err := filepath.Abs(bin)
	if err != nil {
		return failed(err)
	}
	if params == nil {
		params = map[string]any{}
	}
	input, err := json.Marshal(params)
	if err != nil {
		return failed(errors.New("invalid spatial arguments"))
	}
	if len(input) > 64<<10 {
		return failed(errors.New("spatial request exceeds 64 KiB"))
	}
	run, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(run, bin, "--host-spatial-solve-v1")
	cmd.Dir = filepath.Dir(bin)
	cmd.Stdin = bytes.NewReader(input)
	cmd.WaitDelay = time.Second
	stdout, stderr := exportBuffer{limit: 4 << 20}, exportBuffer{limit: 4096}
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err = cmd.Run()
	if run.Err() != nil {
		return failed(run.Err())
	}
	if stdout.exceeded || stderr.exceeded {
		return failed(errors.New("Rust spatial result exceeds the output limit"))
	}
	if err != nil {
		return failed(errors.New("Rust spatial engine could not complete the calculation"))
	}
	var reply struct {
		OK     *bool          `json:"ok"`
		Result map[string]any `json:"result"`
		Error  string         `json:"error"`
	}
	if json.Unmarshal(stdout.buffer.Bytes(), &reply) != nil || reply.OK == nil {
		return failed(errors.New("invalid result from the Rust spatial engine"))
	}
	if !*reply.OK && reply.Error != "" {
		return failed(errors.New(reply.Error))
	}
	if !*reply.OK || reply.Result == nil {
		return failed(errors.New("invalid result from the Rust spatial engine"))
	}
	return toolResult{Success: true, Data: reply.Result}
}

// Go grants read access through os.Root. The Rust worker receives only the
// already-scoped bytes and a known format, never a user-controlled path.
func inspect3DAssetTool(ctx context.Context, sc *scope, params map[string]any) toolResult {
	if err := ctx.Err(); err != nil {
		return failed(err)
	}
	if err := noHostFlags(params); err != nil {
		return failed(err)
	}
	rawPath := strings.TrimSpace(str(params, "path", ""))
	if rawPath == "" {
		return failed(errors.New("inspect_3d_asset requires 'path' parameter"))
	}
	scoped, err := sc.open(rawPath, false)
	if err != nil {
		return failed(err)
	}
	defer scoped.Close()
	ext := strings.ToLower(filepath.Ext(scoped.absolute))
	switch ext {
	case ".obj", ".stl", ".gltf", ".glb":
	default:
		return failed(fmt.Errorf("unsupported 3D asset format '%s'; supported: .gltf, .glb, .obj, .stl", ext))
	}
	bin := sessionExportBinary()
	if bin == "" {
		return failed(errors.New("Rust 3D asset inspector is unavailable; install the matching aria-native package"))
	}
	bin, err = filepath.Abs(bin)
	if err != nil {
		return failed(err)
	}
	input, err := readRegular(scoped, 64<<20)
	if err != nil {
		return failed(err)
	}
	run, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(run, bin, "--host-asset-inspect-v1", ext)
	cmd.Dir = filepath.Dir(bin)
	cmd.Stdin = bytes.NewReader(input)
	cmd.WaitDelay = time.Second
	stdout, stderr := exportBuffer{limit: 64 << 10}, exportBuffer{limit: 4096}
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err = cmd.Run()
	if run.Err() != nil {
		return failed(run.Err())
	}
	if stdout.exceeded || stderr.exceeded {
		return failed(errors.New("Rust 3D asset inspection exceeds the output limit"))
	}
	if err != nil {
		return failed(errors.New("Rust 3D asset inspector could not complete; check the matching aria-native package"))
	}
	var reply struct {
		OK     *bool          `json:"ok"`
		Result map[string]any `json:"result"`
		Error  string         `json:"error"`
	}
	if json.Unmarshal(stdout.buffer.Bytes(), &reply) != nil || reply.OK == nil {
		return failed(errors.New("invalid result from the Rust 3D asset inspector"))
	}
	if !*reply.OK && reply.Error != "" {
		return failed(errors.New(reply.Error))
	}
	if !*reply.OK || reply.Result == nil {
		return failed(errors.New("invalid result from the Rust 3D asset inspector"))
	}
	return toolResult{Success: true, Data: reply.Result}
}

// Go authorizes the read through os.Root. It retains the shared OOXML reader
// used for contextual documents (including worksheet names and cached formula
// values), but passes only selected worksheet rows to the Rust data worker.
func tabularDataTool(ctx context.Context, sc *scope, op string, params map[string]any) toolResult {
	if err := ctx.Err(); err != nil {
		return failed(err)
	}
	if op != "inspect_data" && op != "aggregate_data" {
		return failed(errors.New("unsupported tabular operation"))
	}
	if err := noHostFlags(params); err != nil {
		return failed(err)
	}
	path := strings.TrimSpace(str(params, "path", ""))
	if path == "" {
		return failed(fmt.Errorf("%s requires 'path' parameter", op))
	}
	if op == "aggregate_data" && strings.TrimSpace(str(params, "group_by", "")) == "" {
		return failed(errors.New("aggregate_data requires 'group_by' parameter"))
	}
	p, err := sc.open(path, false)
	if err != nil {
		return failed(err)
	}
	defer p.Close()
	ext := strings.TrimPrefix(strings.ToLower(filepath.Ext(p.absolute)), ".")
	switch ext {
	case "csv", "tsv", "txt", "jsonl", "xlsx", "xlsm":
	case "json":
		if op == "aggregate_data" {
			return failed(errors.New("unsupported tabular format '.json' for aggregate_data"))
		}
	default:
		return failed(fmt.Errorf("unsupported tabular format '.%s'", ext))
	}
	bin := sessionExportBinary()
	if bin == "" {
		return failed(errors.New("Rust tabular worker is unavailable; install the matching aria-native package"))
	}
	bin, err = filepath.Abs(bin)
	if err != nil {
		return failed(err)
	}
	run, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	payload, err := readRegular(p, 32<<20)
	if err != nil {
		return failed(err)
	}
	meta := map[string]any{"op": op, "format": ext, "name": filepath.Base(p.absolute)}
	for _, key := range []string{"max_rows", "head", "group_by", "metric", "function", "top_n"} {
		switch v := params[key].(type) {
		case string:
			meta[key] = v
		case float64:
			meta[key] = v
		case int:
			meta[key] = v
		}
	}
	if ext == "xlsx" || ext == "xlsm" {
		limit := 50002 // Header + maximum accepted data rows + overflow sentinel.
		if op == "inspect_data" {
			n := integer(params, "max_rows", 10000)
			if n < 1 {
				n = 10000
			}
			limit = min(n, 50000) + 1
		}
		book, err := xlsxReadWorkbook(run, payload, limit)
		if err != nil {
			return failed(err)
		}
		chosen, names, err := selectXlsxSheet(book, strings.TrimSpace(str(params, "sheet", "")))
		if err != nil {
			return failed(err)
		}
		payload, err = json.Marshal(map[string]any{
			"sheet": chosen.Name, "sheets": names, "formula_count": chosen.FormulaCount, "rows": chosen.Rows,
		})
		if err != nil {
			return failed(errors.New("could not encode selected workbook rows"))
		}
		meta["format"] = "workbook"
	}
	header, err := json.Marshal(meta)
	if err != nil || len(header)+1 > 8<<10 || len(payload) > 32<<20 {
		return failed(errors.New("tabular arguments or data exceed the worker limit"))
	}
	cmd := exec.CommandContext(run, bin, "--host-tabular-tool-v1")
	cmd.Dir = filepath.Dir(bin)
	cmd.Stdin = io.MultiReader(bytes.NewReader(append(header, '\n')), bytes.NewReader(payload))
	cmd.WaitDelay = time.Second
	stdout, stderr := exportBuffer{limit: (512 << 10) + 1}, exportBuffer{limit: 4096}
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err = cmd.Run()
	if run.Err() != nil {
		return failed(run.Err())
	}
	if stdout.exceeded || stderr.exceeded {
		return failed(errors.New("Rust tabular result exceeds the output limit"))
	}
	if err != nil {
		return failed(errors.New("Rust tabular worker could not complete; check the matching aria-native package"))
	}
	var reply struct {
		OK     *bool          `json:"ok"`
		Result map[string]any `json:"result"`
		Error  string         `json:"error"`
	}
	if json.Unmarshal(stdout.buffer.Bytes(), &reply) != nil || reply.OK == nil {
		return failed(errors.New("invalid result from the Rust tabular worker"))
	}
	if !*reply.OK && reply.Error != "" {
		return failed(errors.New(reply.Error))
	}
	if !*reply.OK || reply.Result == nil {
		return failed(errors.New("invalid result from the Rust tabular worker"))
	}
	if op == "inspect_data" {
		reply.Result["path"] = p.absolute
	}
	return toolResult{Success: true, Data: reply.Result}
}
