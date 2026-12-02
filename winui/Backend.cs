using System.Collections.Concurrent;
using System.Text;
using System.Text.Json;
using Microsoft.UI.Dispatching;

namespace DeskCast.Panel;

internal sealed class Backend
{
    private readonly StreamWriter outgoing = new(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
    private readonly StreamReader incoming = new(Console.OpenStandardInput(), new UTF8Encoding(false));
    private readonly ConcurrentDictionary<long, TaskCompletionSource<JsonElement>> pending = new();
    private long sequence;
    public event Action<string, JsonElement>? Event;
    public event Action? Disconnected;

    public void Listen(DispatcherQueue queue) => _ = Task.Run(async () =>
    {
        try
        {
            while (await incoming.ReadLineAsync() is { } line)
            {
                using var document = JsonDocument.Parse(line);
                var message = document.RootElement;
                if (message.TryGetProperty("id", out var id) && pending.TryRemove(id.GetInt64(), out var waiter))
                {
                    if (message.TryGetProperty("error", out var error))
                        waiter.TrySetException(new InvalidOperationException(error.GetString()));
                    else
                        waiter.TrySetResult(message.GetProperty("result").Clone());
                }
                else if (message.TryGetProperty("event", out var type))
                {
                    var name = type.GetString()!;
                    var payload = message.Property("payload").Clone();
                    queue.TryEnqueue(() => Event?.Invoke(name, payload));
                }
            }
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error);
        }
        finally
        {
            foreach (var waiter in pending.Values)
                waiter.TrySetException(new IOException("Display Cast disconnected."));
            queue.TryEnqueue(() => Disconnected?.Invoke());
        }
    });

    public async Task<JsonElement> Call(string method, object? parameters = null)
    {
        var id = Interlocked.Increment(ref sequence);
        var waiter = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        pending[id] = waiter;
        try
        {
            var message = JsonSerializer.Serialize(new { id, method, @params = parameters });
            lock (outgoing)
                outgoing.WriteLine(message);
            return await waiter.Task.WaitAsync(TimeSpan.FromSeconds(45));
        }
        finally
        {
            pending.TryRemove(id, out _);
        }
    }
}

internal static class Payload
{
    public static JsonElement Property(this JsonElement value, string key) =>
        value.ValueKind == JsonValueKind.Object && value.TryGetProperty(key, out var result) ? result : default;
    public static string? Text(this JsonElement value, string key) =>
        value.Property(key) is { ValueKind: JsonValueKind.String } child ? child.GetString() : null;
    public static bool Flag(this JsonElement value, string key) => value.Property(key).ValueKind == JsonValueKind.True;
    public static int? Number(this JsonElement value, string key) =>
        value.Property(key) is { ValueKind: JsonValueKind.Number } child && child.TryGetInt32(out var number) ? number : null;
    public static IEnumerable<JsonElement> Items(this JsonElement value) =>
        value.ValueKind == JsonValueKind.Array ? value.EnumerateArray() : Enumerable.Empty<JsonElement>();
    public static string[] Strings(this JsonElement value, string key) =>
        value.Property(key).Items().Where(item => item.ValueKind == JsonValueKind.String).Select(item => item.GetString()!).ToArray();
}
